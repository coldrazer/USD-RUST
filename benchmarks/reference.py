#!/usr/bin/env python3
"""Time one operation in Pixar's build; the counterpart of `oxusd bench`.

Each operation is one or two calls into Pixar's C++ library, so Python's own
overhead is a few microseconds.

    reference.py <operation> <file> <scratch file> <count>
"""
import gc
import sys
import time

from pxr import Sdf, Usd, UsdGeom


def memory(field):
    try:
        for line in open("/proc/self/status"):
            if line.startswith(field + ":"):
                return int(line.split()[1]) * 1024
    except OSError:
        pass
    return 0


def main():
    op, path, scratch, count = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
    stage = Usd.Stage.Open(path) if op in ("flatten", "bounds") else None
    root = stage.GetPseudoRoot() if stage else None
    run = {
        "read-usda": lambda: Sdf.Layer.OpenAsAnonymous(path),
        "read-list": lambda: [Sdf.Layer.OpenAsAnonymous(f) for f in open(path).read().splitlines()],
        "read-usdc": lambda: Sdf.Layer.OpenAsAnonymous(path),
        "usda-to-usdc": lambda: Sdf.Layer.OpenAsAnonymous(path).Export(scratch),
        "usdc-to-usda": lambda: Sdf.Layer.OpenAsAnonymous(path).Export(scratch),
        "open-stage": lambda: Usd.Stage.Open(path),
        "flatten": lambda: stage.Flatten(),
        "bounds": lambda: UsdGeom.BBoxCache(Usd.TimeCode.Default(), ["default"]).ComputeWorldBound(root),
    }[op]
    gc.disable()
    try:
        with open("/proc/self/clear_refs", "w") as f:
            f.write("5")  # Forget the peak reached while getting ready.
    except OSError:
        pass
    before = memory("VmRSS")
    for i in range(count):
        start = time.perf_counter()
        result = run()
        seconds = time.perf_counter() - start
        del result
        if i == 0:
            print(max(0, memory("VmHWM") - before))
        print(seconds)


if __name__ == "__main__":
    main()
