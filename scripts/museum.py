#!/usr/bin/env python3
"""Check composition against the expected results in the OpenUSD repository.

    museum.py <path to OpenUSD> [--show N]

Runs `oxusd compose` on every testPcpCompositionResults test registered in
pxr/usd/pcp/CMakeLists.txt and compares its output with the baseline. Tests
that need a non-default environment setting are skipped and counted.
"""
import argparse
import difflib
import os
import re
import shlex
import subprocess

EXE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "oxusd")


def tests(repo):
    text = open(os.path.join(repo, "pxr/usd/pcp/CMakeLists.txt")).read()
    for body in re.findall(r"pxr_register_test\((.*?)\n\)", text, re.S):
        cmd = re.search(r'testPcpCompositionResults (.*)"', body)
        base = re.search(r"STDOUT_REDIRECT (\S+)", body)
        env = re.search(r"TESTENV (\S+)", body)
        if cmd and base and env and "--dumpPath" not in cmd[1]:
            legacy = re.search(r"(PROHIBIT_INVALID_VARIANT_SELECTIONS|ELIDED_ORIGINS)=(0|false)", body)
            yield body.split()[0], env[1], shlex.split(cmd[1]), base[1], bool(legacy)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("repo")
    ap.add_argument("--show", type=int, default=0)
    a = ap.parse_args()
    same, bad, prims, prims_same, skipped = 0, [], 0, 0, 0
    for name, env, args, base, legacy in tests(a.repo):
        if legacy:
            skipped += 1
            continue
        d = os.path.join(a.repo, "pxr/usd/pcp", env)
        cmd, layer, it = [EXE, "compose", "--fallback", "standin=render"], None, iter(args)
        for x in it:
            if x == "--session":
                cmd += [x, next(it)]
            elif x == "--payloads":
                r = next(it)
                m = re.match(r"\^\(\?!(.*)\)", r)
                cmd += ["--no-payloads", m[1]] if m else ["--payloads", r.replace(".*", "")]
            elif x == "--errorFile":
                next(it)
            elif not x.startswith("--"):
                layer = x
        out = subprocess.run(cmd + [layer], cwd=d, capture_output=True, text=True).stdout
        want = open(os.path.join(d, "baseline", base)).read()
        want = want[want.index("-" * 72):] if "-" * 72 in want else want
        split = lambda t: dict(re.findall(r"composing <(.*?)>\n(.*?)(?=\n-{72}|\Z)", t, re.S))
        w, o = split(want), split(out)
        prims += len(w)
        prims_same += sum(o.get(k) == v for k, v in w.items())
        if want == out:
            same += 1
        else:
            bad.append((name, want, out))
    n = same + len(bad)
    print("%d of %d museum scenes identical (%.2f%%); %d of %d prims (%.2f%%); "
          "%d skipped (legacy settings)"
          % (same, n, 100.0 * same / n, prims_same, prims, 100.0 * prims_same / prims, skipped))
    for name, w, o in bad[: a.show]:
        print("\n" + name)
        d = difflib.unified_diff(w.splitlines(), o.splitlines(), "expected", "oxusd", lineterm="", n=2)
        for _, l in zip(range(22), d):
            print("   ", l[:170])
    return 0 if not bad else 1


if __name__ == "__main__":
    raise SystemExit(main())
