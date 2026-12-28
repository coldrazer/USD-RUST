#!/usr/bin/env python3
"""Run one operation on every listed file with Pixar's usd-core.

    reference.py <mode> <file list> <output dir>

Writes <index>.txt per file, in the format `oxusd parity` uses.
Needs `pip install usd-core`.
"""
import os
import sys

from pxr import Sdf, Tf


def usda(path):
    fmt = Sdf.FileFormat.FindById("usda")
    layer = Sdf.Layer.CreateAnonymous(".usda")
    with open(path, "rb") as f:
        head = f.read(5)
    if head != b"#usda" and head != b"#sdf ":
        raise RuntimeError("not a text layer")
    layer = Sdf.Layer.OpenAsAnonymous(path)
    if not layer:
        raise RuntimeError("failed to parse")
    return layer.ExportToString()


MODES = {"usda": usda}


def main():
    mode, listing, out = sys.argv[1:4]
    os.makedirs(out, exist_ok=True)
    # Expected failures are part of the comparison, so keep stderr quiet.
    os.dup2(os.open(os.devnull, os.O_WRONLY), 2)
    for i, path in enumerate(open(listing).read().splitlines()):
        try:
            text = MODES[mode](path)
        except Exception as e:  # noqa: BLE001 - any failure is a result here
            text = "ERROR %s\n" % str(e).replace("\n", " ")
        with open(os.path.join(out, "%d.txt" % i), "w", errors="surrogateescape", newline="") as f:
            f.write(text)


if __name__ == "__main__":
    main()
