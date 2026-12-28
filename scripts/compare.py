#!/usr/bin/env python3
"""Compare two result directories written by reference.py and `oxusd parity`.

    compare.py <file list> <reference dir> <oxusd dir> [--show N]
"""
import argparse
import difflib
import os


def load(d, i):
    try:
        with open(os.path.join(d, "%d.txt" % i), "rb") as f:
            return f.read()
    except FileNotFoundError:
        return b"MISSING"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("files")
    ap.add_argument("reference")
    ap.add_argument("ours")
    ap.add_argument("--show", type=int, default=0, help="print the first N differences")
    a = ap.parse_args()
    files = open(a.files).read().splitlines()
    same = both_fail = 0
    bad = []
    for i, f in enumerate(files):
        r, o = load(a.reference, i), load(a.ours, i)
        rf, of = r.startswith(b"ERROR"), o.startswith((b"ERROR", b"PANIC", b"MISSING"))
        if rf and o.startswith(b"ERROR"):
            both_fail += 1
        elif r == o:
            same += 1
        else:
            kind = "only reference rejects" if rf else "only oxusd rejects" if of else "differs"
            bad.append((i, f, kind, r, o))
    n = len(files)
    print("%d files: %d identical, %d rejected by both, %d mismatched -> %.2f%% agreement"
          % (n, same, both_fail, len(bad), 100.0 * (same + both_fail) / max(n, 1)))
    for i, f, kind, r, o in bad[: a.show]:
        print("\n[%d] %s: %s" % (i, kind, f))
        if kind == "differs":
            d = difflib.unified_diff(r.decode("utf8", "replace").splitlines(),
                                     o.decode("utf8", "replace").splitlines(), "reference", "oxusd", lineterm="", n=1)
            for _, l in zip(range(14), d):
                print("   ", l[:180])
        else:
            print("   ", (r if kind != "only reference rejects" else o)[:160] if kind != "only oxusd rejects" else o[:200])
    return 0 if not bad else 1


if __name__ == "__main__":
    raise SystemExit(main())
