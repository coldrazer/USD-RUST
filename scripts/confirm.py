#!/usr/bin/env python3
"""Say whether the last run of verify.sh agrees with the published results.

    confirm.py

Fails if a file differs that is not listed in docs/data/differences.csv, or if
any composition scene differs. New differences in scenes with instances are
reported but allowed: Pixar's build does not always pick the same instance to
stand for the others, so its own answer changes from run to run.
"""
import os
import re

import report


def varies(check, file, cause):
    """Whether Pixar's build itself gives changing answers here."""
    instances = "Instanc" in file or cause == "Prototypes numbered in another order"
    return instances and re.match("Flatten|Query|Geometry", check) is not None


def main():
    data = os.path.join(report.ROOT, "docs", "data")
    published = {(d["check"], d["file"]) for d in report.table(os.path.join(data, "differences.csv"))}
    files = {r["check"]: int(r["files"]) for r in report.table(os.path.join(data, "match-rates.csv"))}
    found = {(check, file): cause for check, file, _, cause in report.differences()}
    fresh = {k: c for k, c in found.items() if k not in published}
    worse = [k for k, c in fresh.items() if not varies(*k, c)]
    counted = {r[0]: int(r[1]) for r in report.summary()}
    for check, n in files.items():
        if counted.get(check) != n:
            print("%s: published for %d files, this run had %s" % (check, n, counted.get(check)))
    for check, file in worse:
        print("New difference: %s: %s" % (check, file))
    text = open(os.path.join(report.OUT, "museum.txt")).read()
    same, scenes = map(int, re.search(r"(\d+) of (\d+) museum scenes", text).groups())
    print("Composition scenes: %d of %d" % (same, scenes))
    print("Differences: %d published, %d in this run" % (len(published), len(found)))
    if len(fresh) > len(worse):
        print("%d are new, in scenes where Pixar's own answer varies" % (len(fresh) - len(worse)))
    ok = not worse and same == scenes and counted == files
    print("This run agrees with the published results." if ok else "This run does NOT agree with the published results.")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
