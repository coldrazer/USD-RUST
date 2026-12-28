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


def layer(path):
    """Any layer format, as text."""
    opened = Sdf.Layer.OpenAsAnonymous(path)
    if not opened:
        raise RuntimeError("failed to open")
    return opened.ExportToString()


def to_usdc(path, out):
    """Convert a text layer to binary."""
    opened = Sdf.Layer.OpenAsAnonymous(path)
    if not opened:
        raise RuntimeError("failed to open")
    opened.Export(out)


MODES = {"usda": usda, "layer": layer}


def main():
    mode, listing, out = sys.argv[1:4]
    os.makedirs(out, exist_ok=True)
    # Expected failures are part of the comparison, so keep stderr quiet.
    os.dup2(os.open(os.devnull, os.O_WRONLY), 2)
    for i, path in enumerate(open(listing).read().splitlines()):
        try:
            if mode == "to-usdc":
                to_usdc(path, os.path.join(out, "%d.usdc" % i))
                continue
            text = MODES[mode](path)
        except Exception as e:  # noqa: BLE001 - any failure is a result here
            if mode == "to-usdc":
                continue
            text = "ERROR %s\n" % str(e).replace("\n", " ")
        with open(os.path.join(out, "%d.txt" % i), "w", errors="surrogateescape", newline="") as f:
            f.write(text)


if __name__ == "__main__":
    main()
