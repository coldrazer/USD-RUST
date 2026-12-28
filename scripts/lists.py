#!/usr/bin/env python3
"""List the USD files under a directory by format, for check.sh.

    lists.py <directory> <output dir>

Writes usda.list, usdc.list, usdz.list and all.list.
"""
import os
import sys

HEADS = {b"#usda": "usda", b"#sdf ": "usda", b"PXR-U": "usdc", b"PK\x03\x04": "usdz"}


def main():
    top, out = sys.argv[1:3]
    lists = {"usda": [], "usdc": [], "usdz": []}
    for d, _, files in os.walk(os.path.realpath(top)):
        for f in files:
            ext = os.path.splitext(f)[1].lower()
            path = os.path.join(d, f)
            if ext not in (".usd", ".usda", ".usdc", ".usdz") or not os.path.isfile(path):
                continue
            with open(path, "rb") as h:
                head = h.read(5)
            # Files with broken headers go by name, to check they are refused.
            kind = HEADS.get(head) or HEADS.get(head[:4]) or ext[1:]
            lists["usda" if kind == "usd" else kind].append(path)
    os.makedirs(out, exist_ok=True)
    everything = []
    for kind, paths in lists.items():
        everything += sorted(paths)
        with open(os.path.join(out, kind + ".list"), "w") as h:
            h.writelines(p + "\n" for p in sorted(paths))
    with open(os.path.join(out, "all.list"), "w") as h:
        h.writelines(p + "\n" for p in everything)
    print("%d files: %s" % (len(everything), ", ".join("%d %s" % (len(v), k) for k, v in lists.items())))


if __name__ == "__main__":
    main()
