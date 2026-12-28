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
row() { # <label> <file list> <reference results> <our results>
    # compare.py fails when anything differs, which is a result, not an error.
    local diff=$out/diff-$(basename "$4").txt line
    python3 scripts/compare.py "$2" "$out/$3" "$out/$4" --show 1000 >"$diff" || true
    line=$(head -1 "$diff")
    echo "$1: $line"
    echo "$line" | sed -E "s/^([0-9]+) files: ([0-9]+) identical, ([0-9]+) rejected by both, ([0-9]+) mismatched -> (.*) agreement/| $1 | \1 | \2 | \3 | \4 | \5 |/" >>$summary
}
same() { # <label> <mode> <list>: run a mode here and in the reference
    scripts/check.sh "$2" "$out/$3.list" >/dev/null 2>&1 || true
    row "$1" "$out/$3.list" "ref-$2-$3" "ox-$2-$3"
}
listing() { # <directory> <extension> <list>
    find "$PWD/$out/$1" -name "*.$2" | sort -V >"$out/$3.list"
}

same "Read and rewrite \`.usda\`" usda usda
same "Read \`.usdc\`" layer usdc
same "Read \`.usdz\`" layer usdz

[ -d $out/pixar-usdc ] || python3 scripts/reference.py to-usdc $out/usda.list $out/pixar-usdc
listing pixar-usdc usdc pixar-usdc
same "Read \`.usdc\` that Pixar's build wrote" layer pixar-usdc

# Files written here must mean the same to Pixar's build as the originals.
for ext in usdc usdz; do
    rm -rf $out/ox-$ext-files $out/ref-ox-$ext $out/back-$ext
    ./target/release/oxusd parity to-$ext $out/usda.list $out/ox-$ext-files
    listing ox-$ext-files $ext ox-$ext
    python3 scripts/reference.py layer $out/ox-$ext.list $out/ref-ox-$ext
    mkdir $out/back-$ext
    for ((i = 0; i < $(wc -l <$out/usda.list); i++)); do echo "ERROR not written" >$out/back-$ext/$i.txt; done
    i=0
    while read -r f; do
        cp $out/ref-ox-$ext/$i.txt "$out/back-$ext/$(basename "$f" .$ext).txt"
        i=$((i + 1))
    done <$out/ox-$ext.list
    row "Pixar's build reads \`.$ext\` written here" $out/usda.list ref-usda-usda back-$ext
done

same "Compose every prim" pcp all
same "Flatten" flatten all
same "Query a stage: types, metadata, values" stage all
same "Geometry: transforms, bounds, primvars" geom all

# Text files that both accept, for benchmarks/run.py.
i=0
while read -r f; do
    if ! head -c 5 $out/ref-usda-usda/$i.txt | grep -q ERROR && ! head -c 5 $out/ox-usda-usda/$i.txt | grep -qE "ERROR|PANIC"; then
        echo "$f"
    fi
    i=$((i + 1))
done <$out/usda.list >$out/accepted.list

echo
cat $summary
echo
echo "Differences are in $out/diff-*.txt"
echo "Against the repository's own expected composition results:"
python3 scripts/museum.py "$repo"
