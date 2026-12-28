#!/usr/bin/env python3
"""Measure this library against Pixar's build and write benchmarks/results.csv.

    python3 benchmarks/run.py [--corpus <file list>]

One test reads real files. It uses the list that scripts/verify.sh leaves in
parity-out/accepted.list unless --corpus names another, and is left out when
there is neither.

Build first (cargo build --release), and install Pixar's package
(pip install usd-core==26.11). Leave the machine otherwise idle.

Each operation runs in three fresh processes per library, taking turns, with
six runs in each. The first run of a process is thrown away because it also
loads plugins and schemas. The table holds the median of the other fifteen.
Memory can only be measured on Linux and is left blank elsewhere.
"""
import argparse
import csv
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
EXE = os.path.join(HERE, "..", "target", "release", "oxusd")
PROCESSES, RUNS = 3, 6

# operation, scene, what to call it
TESTS = [
    ("read-usda", "meshes.usda", "Read text, large meshes"),
    ("read-usda", "animation.usda", "Read text, animation"),
    ("read-usdc", "meshes.usdc", "Open binary, large meshes"),
    ("read-usdc", "animation.usdc", "Open binary, animation"),
    ("usda-to-usdc", "meshes.usda", "Text to binary, large meshes"),
    ("usda-to-usdc", "animation.usda", "Text to binary, animation"),
    ("usdc-to-usda", "meshes.usdc", "Binary to text, large meshes"),
    ("usdc-to-usda", "animation.usdc", "Binary to text, animation"),
    ("open-stage", "city.usda", "Open stage, 2,000 references"),
    ("open-stage", "instances.usda", "Open stage, 20,000 instances"),
    ("flatten", "city.usda", "Flatten, 2,000 references"),
    ("flatten", "instances.usda", "Flatten, 20,000 instances"),
    ("bounds", "city.usda", "World bounds, 2,000 references"),
    ("bounds", "instances.usda", "World bounds, 20,000 instances"),
]
SCALING = [("open-stage", "city%s.usda" % ("" if n == 2000 else "_%d" % n), "Open stage, %s references" % f"{n:,}")
           for n in (500, 1000, 2000, 4000, 8000)]


def measure(command, op, path, scratch):
    out = subprocess.run([*command, op, path, scratch, str(RUNS)], check=True, capture_output=True, text=True).stdout
    memory, *seconds = out.split()
    return int(memory), [float(s) for s in seconds[1:]]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--corpus", help="a list of .usda files to read as one more test")
    a = ap.parse_args()
    left = os.path.join(HERE, "..", "parity-out", "accepted.list")
    if not a.corpus and os.path.exists(left):
        a.corpus = left
    from pxr import Sdf, Usd

    tools = {"oxusd": [EXE, "bench"], "Pixar": [sys.executable, os.path.join(HERE, "reference.py")]}
    rows = []
    with tempfile.TemporaryDirectory() as d:
        subprocess.run([sys.executable, os.path.join(HERE, "scenes.py"), d], check=True)
        for name in ("meshes", "animation"):
            Sdf.Layer.OpenAsAnonymous(os.path.join(d, name + ".usda")).Export(os.path.join(d, name + ".usdc"))
        tests = [(*t, "operations") for t in TESTS] + [(*t, "scaling") for t in SCALING]
        if a.corpus:
            n = len(open(a.corpus).read().splitlines())
            tests.insert(0, ("read-list", os.path.abspath(a.corpus), "Read text, %s files from OpenUSD" % f"{n:,}", "operations"))
        for op, scene, label, group in tests:
            path = os.path.join(d, scene)
            scratch = os.path.join(d, "out." + op.rsplit("-", 1)[-1])
            size = (os.path.getsize(path) if op != "read-list"
                    else sum(os.path.getsize(f) for f in open(path).read().splitlines()))
            prims = ""
            if op in ("open-stage", "flatten", "bounds"):
                stage = Usd.Stage.Open(path)
                prims = sum(1 for _ in Usd.PrimRange(stage.GetPseudoRoot(), Usd.TraverseInstanceProxies())) - 1
                del stage
            seconds = {t: [] for t in tools}
            memory = {t: [] for t in tools}
            for _ in range(PROCESSES):
                for tool, command in tools.items():
                    m, s = measure(command, op, path, scratch)
                    memory[tool].append(m)
                    seconds[tool] += s
            for tool in tools:
                s = sorted(seconds[tool])
                rows.append({
                    "group": group, "test": label, "operation": op, "scene": os.path.basename(scene), "library": tool,
                    "input_mb": round(size / 1e6, 2), "prims": prims, "median_ms": round(1000 * statistics.median(s), 3),
                    "fastest_ms": round(1000 * s[0], 3), "slowest_ms": round(1000 * s[-1], 3), "runs": len(s),
                    "added_memory_mb": round(statistics.median(memory[tool]) / 1e6, 1) if any(memory[tool]) else "",
                })
            o, p = rows[-2]["median_ms"], rows[-1]["median_ms"]
            print("%-40s %9.1f ms %9.1f ms  %5.2fx" % (label, o, p, p / o), flush=True)
    with open(os.path.join(HERE, "results.csv"), "w", newline="") as f:
        w = csv.DictWriter(f, rows[0].keys(), lineterminator="\n")
        w.writeheader()
        w.writerows(rows)
    cpu = platform.processor()
    if platform.system() == "Darwin":
        cpu = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip() or cpu
    try:
        cpu = next(l.split(":")[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name"))
    except (OSError, StopIteration):
        pass
    rustc = subprocess.run(["rustc", "--version"], capture_output=True, text=True).stdout.split()[1:2]
    machine = {"cpu": cpu, "cores": os.cpu_count(), "system": platform.system(),
               "usd-core": ".".join(str(v) for v in Usd.GetVersion()[1:]), "rust": "".join(rustc)}
    with open(os.path.join(HERE, "machine.json"), "w") as f:
        json.dump(machine, f, indent=2)
        f.write("\n")


if __name__ == "__main__":
    main()
