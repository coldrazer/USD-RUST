#!/usr/bin/env python3
"""Rebuild the charts, the workbook and the tables in the README.

    scripts/verify.sh <path to OpenUSD>     # refreshes the match rates
    python3 benchmarks/run.py               # refreshes the timings
    python3 scripts/report.py               # turns both into docs/ and README.md

Needs openpyxl for the workbook:  pip install openpyxl
Works from docs/data and benchmarks/results.csv alone when parity-out is gone.
"""
import csv
import json
import math
import os
import re

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
OUT = os.path.join(ROOT, "parity-out")
DATA = os.path.join(ROOT, "docs", "data")
CHARTS = os.path.join(ROOT, "docs", "charts")

# In the order of parity-out/summary.md, with the file each one's differences are in.
CHECKS = ["ox-usda-usda", "ox-layer-usdc", "ox-layer-usdz", "ox-layer-pixar-usdc", "back-usdc", "back-usdz",
          "ox-pcp-all", "ox-flatten-all", "ox-stage-all", "ox-geom-all"]


def cause(check, path, text):
    """Why a file differs, as far as its path and the difference tell."""
    if "testSdfUsdcMalformed" in path:
        return "Corrupt file, refused when opened instead of when read"
    if "234_target_and_connection" in path:
        return "Newer syntax that Pixar's 26.11 release refuses"
    if re.search(r"testPcpMuseum|testPcpInstanceKey|testUsdInstancing/", path):
        return "Composition or instancing rules newer than 26.11"
    if "MaterialXConfigAPI" in text or "RiMaterialAPI" in text:
        return "Schemas differ between versions"
    if re.search(r'-\s+(dictionary |asset|asset\[\]).*`', text):
        return "Shows an asset path's value instead of its expression"
    if "testUsdValueClips" in path:
        return "Splines in value clips (known gap)"
    if re.search(r"/22[0-6]_", path):
        return "Spline loops written the 27.02 way"
    if '"mismatch"' in text:
        return "The comparison script could not record Pixar's value"
    if check == "ox-geom-all" and "skel" in text.lower():
        return "Skeleton bounds (known gap)"
    if check == "ox-geom-all" and "VelocityMotion" in path:
        return "Instancer velocities (known gap)"
    if check == "ox-flatten-all" and "Flattened_Prototype" in text:
        return "Prototypes numbered in another order"
    if check.startswith("back") and re.search("displayUnit|varyingRel|namespaced_prop|coloredCubes", path):
        return "Value that Pixar's binary format cannot hold"
    return "Other"


def summary():
    """The rows of parity-out/summary.md, without its headings."""
    lines = list(open(os.path.join(OUT, "summary.md")))[2:]
    return [[c.strip().replace("`", "") for c in line.strip().strip("|").split("|")] for line in lines]


def differences():
    """Each file that differs in parity-out, as check, file, result and cause."""
    originals = open(os.path.join(OUT, "usda.list")).read().splitlines()
    found = []
    for check, row in zip(CHECKS, summary()):
        text = open(os.path.join(OUT, "diff-%s.txt" % check), errors="replace").read()
        for block in re.split(r"\n(?=\[\d+\] )", text)[1:]:
            _, kind, path = re.match(r"\[(\d+)\] ([^:]+): (.*)", block).groups()
            n = re.search(r"-usdc/(\d+)\.usdc$", path)
            if n:
                path = originals[int(n[1])]
            path = re.sub(r"^.*?/(?=(pxr|extras|third_party)/)", "", path)
            kind = {"differs": "Different answer", "only reference rejects": "Only Pixar's build refuses it",
                    "only oxusd rejects": "Only USD-RUST refuses it"}[kind]
            found.append([row[0], path, kind, cause(check, path, block)])
    return found


def collect():
    """Copy the results of verify.sh into docs/data as CSV."""
    if not os.path.exists(os.path.join(OUT, "summary.md")):
        return
    with open(os.path.join(DATA, "match-rates.csv"), "w", newline="") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(["check", "files", "identical", "refused_by_both", "different"])
        w.writerows(r[:5] for r in summary())
    with open(os.path.join(DATA, "differences.csv"), "w", newline="") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(["check", "file", "result", "cause"])
        w.writerows(differences())


def table(path):
    with open(path, newline="") as f:
        return list(csv.DictReader(f))


# --- charts ---------------------------------------------------------------

THEMES = {
    "light": dict(surface="#ffffff", edge="#d1d9e0", text="#1f2328", soft="#59636e", grid="#e6eaef", ours="#f47230",
                  pixar="#257de0", good="#00b894", both="#c3cbd4", bad="#dc3c3d"),
    "dark": dict(surface="#0d1117", edge="#3d444d", text="#f0f6fc", soft="#9198a1", grid="#21262d", ours="#e76624",
                 pixar="#338ced", good="#00a888", both="#4a535e", bad="#eb6263"),
}
FONT = "-apple-system,BlinkMacSystemFont,'Segoe UI','Noto Sans',Helvetica,Arial,sans-serif"


class Svg:
    def __init__(self, theme, width, height, title, subtitle, description):
        self.c, self.w, self.h = THEMES[theme], width, height
        self.parts = [
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %d %d" width="%d" height="%d" role="img" '
            'aria-label="%s" font-family="%s">' % (width, height, width, height, esc(description), FONT),
            '<rect x=".5" y=".5" width="%d" height="%d" rx="8" fill="%s" stroke="%s"/>'
            % (width - 1, height - 1, self.c["surface"], self.c["edge"])]
        self.text(28, 40, title, 19, weight=600)
        self.text(28, 63, subtitle, 13.5, "soft")

    def text(self, x, y, s, size=13, color="text", anchor="start", weight=400):
        self.parts.append('<text x="%.1f" y="%.1f" font-size="%g" fill="%s" text-anchor="%s" font-weight="%d" '
                          'stroke="%s" stroke-width="4" stroke-linejoin="round" paint-order="stroke">%s</text>'
                          % (x, y, size, self.c[color], anchor, weight, self.c["surface"], esc(s)))

    def line(self, x1, y1, x2, y2, color="grid", width=1):
        self.parts.append('<line x1="%.1f" y1="%.1f" x2="%.1f" y2="%.1f" stroke="%s" stroke-width="%g"/>'
                          % (x1, y1, x2, y2, self.c[color], width))

    def bar(self, x, y, w, h, color, left=0, right=0):
        """A bar whose left and right ends are rounded by the given amounts."""
        left, right = min(left, w / 2), min(right, w / 2)
        self.parts.append(
            '<path fill="%s" d="M%.2f %.1fh%.2fa%g %g 0 0 1 %g %gv%.2fa%g %g 0 0 1 -%g %gh-%.2fa%g %g 0 0 1 -%g -%gv-%.2fa%g %g 0 0 1 %g -%gz"/>'
            % (self.c[color], x + left, y, w - left - right, right, right, right, right, h - 2 * right, right, right,
               right, right, w - left - right, left, left, left, left, h - 2 * left, left, left, left, left))

    def dot(self, x, y, color):
        self.parts.append('<circle cx="%.1f" cy="%.1f" r="6" fill="%s" stroke="%s" stroke-width="2"/>'
                          % (x, y, self.c[color], self.c["surface"]))

    def legend(self, x, y, items):
        for color, label in items:
            self.parts.append('<rect x="%.1f" y="%.1f" width="11" height="11" rx="3" fill="%s"/>' % (x, y - 10, self.c[color]))
            self.text(x + 17, y, label, 13, "soft")
            x += 17 + 7.1 * len(label) + 24

    def save(self, name, theme):
        with open(os.path.join(CHARTS, "%s-%s.svg" % (name, theme)), "w") as f:
            f.write("\n".join(self.parts) + "\n</svg>\n")


def esc(s):
    return str(s).replace("&", "&amp;").replace("<", "&lt;").replace('"', "&quot;")


def percent(r):
    return 100 * (int(r["identical"]) + int(r["refused_by_both"])) / int(r["files"])


def match_chart(rows, theme):
    left, right, top, step = 330, 130, 112, 34
    s = Svg(theme, 960, top + step * len(rows) + 22, "Same answers as Pixar's build",
            "Every USD file in the OpenUSD repository, run through both and compared as text",
            "Share of files where both libraries agree, from %.1f%% to 100%%" % min(map(percent, rows)))
    s.legend(28, 92, [("good", "Identical"), ("both", "Refused by both"), ("bad", "Different")])
    width = s.w - left - right
    s.text(s.w - 28, 92, "Agreement", 13, "soft", "end")
    for i, r in enumerate(rows):
        y = top + i * step
        s.text(left - 16, y + 15, r["check"], 14, anchor="end")
        n = int(r["files"])
        x = left
        parts = [(k, c) for k, c in (("identical", "good"), ("refused_by_both", "both"), ("different", "bad")) if int(r[k])]
        # Thin slices are widened enough to see, at the expense of the first.
        widths = [max(width * int(r[k]) / n, 4) for k, _ in parts]
        widths[0] -= sum(widths) - width
        for j, ((key, color), w) in enumerate(zip(parts, widths)):
            gap = 2 if j + 1 < len(parts) else 0
            s.bar(x, y, max(w - gap, 2), 20, color, 0, 4 if not gap and w > 8 else 0)
            x += w
        s.text(s.w - 28, y + 15, "%.1f%%" % percent(r), 14, anchor="end", weight=600)
    s.save("match", theme)


def pairs(results, group):
    tests = {}
    for r in results:
        if r["group"] == group:
            tests.setdefault(r["test"], {})[r["library"]] = r
    return tests


def times(x, tick=False):
    return "%.0f×" % x if tick or x >= 9.95 else "%.1f×" % x


def speed_chart(tests, theme):
    ratios = [(t, float(p["Pixar"]["median_ms"]) / float(p["oxusd"]["median_ms"])) for t, p in tests.items()]
    ratios.sort(key=lambda r: -r[1])
    ahead = sum(r > 1 for _, r in ratios)
    left, right, top, step = 330, 70, 128, 32
    s = Svg(theme, 960, top + step * len(ratios) + 48, "Speed against Pixar's C++ build",
            "How many times faster the quicker library is, on a log scale. Median of 15 runs.",
            "This library is faster in %d of %d tests" % (ahead, len(ratios)))
    s.legend(28, 92, [("ours", "USD-RUST is faster"), ("pixar", "Pixar's build is faster")])
    lo = min(0.25, min(r for _, r in ratios)) / 1.6
    hi = max(4, max(r for _, r in ratios)) * 1.25
    at = lambda v: left + (s.w - left - right) * math.log(v / lo) / math.log(hi / lo)
    bottom = top + step * len(ratios)
    for v in (1 / 30, 1 / 10, 1 / 3, 1, 3, 10):
        if lo < v < hi:
            s.line(at(v), top - 8, at(v), bottom, "soft" if v == 1 else "grid")
            s.text(at(v), bottom + 20, "same" if v == 1 else times(max(v, 1 / v), True), 12.5, "soft", "middle")
    for i, (t, r) in enumerate(ratios):
        y = top + i * step
        s.text(left - 16, y + 14, t, 14, anchor="end")
        a, b = sorted((at(1), at(r)))
        if r > 1:
            s.bar(a + 1, y, max(b - a - 1, 1), 18, "ours", 0, 4)
            s.text(b + 8, y + 14, times(r), 13.5, weight=600)
        else:
            s.bar(a, y, max(b - a - 1, 1), 18, "pixar", 4, 0)
            s.text(a - 8, y + 14, times(1 / r), 13.5, anchor="end", weight=600)
    s.save("speed", theme)


def memory_chart(tests, theme):
    rows = [(t, float(p["oxusd"]["added_memory_mb"]), float(p["Pixar"]["added_memory_mb"])) for t, p in tests.items()]
    rows.sort(key=lambda r: -r[1])
    left, right, top, step = 330, 60, 128, 30
    s = Svg(theme, 960, top + step * len(rows) + 48, "Memory each operation adds",
            "Highest point above what the process held before the operation began. Lower is better.",
            "Peak memory of both libraries for %d operations" % len(rows))
    s.legend(28, 92, [("ours", "USD-RUST"), ("pixar", "Pixar's build")])
    top_value = max(max(a, b) for _, a, b in rows)
    tick = 50 if top_value <= 300 else 100
    hi = tick * math.ceil(top_value / tick)
    at = lambda v: left + (s.w - left - right) * v / hi
    bottom = top + step * len(rows)
    for v in range(0, hi + 1, tick):
        s.line(at(v), top - 10, at(v), bottom - 4)
        s.text(at(v), bottom + 18, "%d MB" % v if v else "0", 12.5, "soft", "middle")
    for i, (t, ours, pixar) in enumerate(rows):
        y = top + i * step + 8
        s.text(left - 16, y + 5, t, 14, anchor="end")
        s.line(at(min(ours, pixar)), y, at(max(ours, pixar)), y, "both", 2)
        s.dot(at(pixar), y, "pixar")
        s.dot(at(ours), y, "ours")
    s.save("memory", theme)


def has_memory(tests):
    return all(r["added_memory_mb"] for p in tests.values() for r in p.values())


def structure(theme):
    """How the crates build on each other."""
    s = Svg(theme, 960, 218, "How the crates fit together", "Each one uses those to its left",
            "Files are read by oxusd-sdf, composed by oxusd-pcp, presented by oxusd-stage, measured by oxusd-geom and used by the oxusd command")
    steps = [("Files", ".usda .usdc .usdz"), ("oxusd-sdf", "layers and values"), ("oxusd-pcp", "composition"),
             ("oxusd-stage", "prims, time, schemas"), ("oxusd-geom", "transforms, bounds"), ("oxusd", "command line")]
    w, h, gap, y = 134, 62, 20, 88
    for i, (name, what) in enumerate(steps):
        x = 28 + i * (w + gap)
        s.parts.append('<rect x="%g" y="%g" width="%g" height="%g" rx="8" fill="%s" stroke="%s" stroke-width="1.5"/>'
                       % (x, y, w, h, s.c["grid"] if i else s.c["surface"], s.c["ours"] if i else s.c["both"]))
        for dy, t, size, color, weight in ((27, name, 14.5, "text", 600), (47, what, 12, "soft", 400)):
            s.parts.append('<text x="%g" y="%g" font-size="%g" fill="%s" font-weight="%d" text-anchor="middle">%s</text>'
                           % (x + w / 2, y + dy, size, s.c[color], weight, esc(t)))
        if i:
            m = y + h / 2
            s.parts.append('<path d="M%g %gh%gm-5 -5l5 5l-5 5" fill="none" stroke="%s" stroke-width="1.5" stroke-linecap="round" '
                           'stroke-linejoin="round"/>' % (x - gap + 3, m, gap - 6, s.c["soft"]))
    s.text(28, 188, "oxusd-gf, the math, sits under all of them.", 13, "soft")
    s.save("structure", theme)


# --- workbook ---------------------------------------------------------------

COVERAGE = [
    ("gf", "Math", "Core", "Vectors, matrices, quaternions, half floats, ranges and boxes that the rest needs"),
    ("sdf", "Layers", "Ported", "Paths, values, list edits, layers, and the .usda, .usdc and .usdz formats"),
    ("vt", "Value arrays", "Core", "Inside oxusd-sdf"),
    ("ts", "Splines", "Core", "Reading, writing and evaluating; not across value clips"),
    ("ar", "Asset lookup", "Core", "Files, packages and search paths; no custom resolvers"),
    ("pcp", "Composition", "Ported", "All arcs, variants, relocates and instancing keys; no dynamic file formats, permissions or symmetry"),
    ("usd", "Stages", "Ported", "Prims, properties, value resolution, clips, schemas, instancing, flattening; edits recompose everything"),
    ("usdGeom", "Geometry", "Core", "Transforms, visibility, purpose, extents, bounds, primvars, mesh triangulation"),
    ("kind", "Model kinds", "Core", "Built-in kinds"),
    ("usdShade, usdLux, usdSkel, usdPhysics, usdVol, usdRender, usdUI and others", "Other schemas", "Data only",
     "Prims, properties and fallback values load; no behavior such as skinning or shading networks"),
    ("usdUtils", "Utilities", "Partly", "Packaging and checking, in the oxusd command"),
    ("bin (usdcat, usdtree and others)", "Command-line tools", "Partly", "oxusd cat, flatten, tree, info, get, bounds, check, pack"),
    ("plug, tf, arch, work, trace", "C++ foundations", "Not needed", "Rust's standard library takes their place"),
    ("exec, vdf, ef, esf", "Computed values", "Not ported", ""),
    ("imaging (Hydra, Storm)", "Rendering", "Not ported", ""),
    ("usdImaging, usdview", "Viewer", "Not ported", ""),
    ("plugin (Alembic, Draco), usdMtlx", "Other file formats", "Not ported", ""),
    ("Python bindings", "Scripting", "Not ported", ""),
]


def workbook(rates, differences, results, machine):
    from openpyxl import Workbook
    from openpyxl.chart import BarChart, Reference
    from openpyxl.styles import Alignment, Border, Font, PatternFill, Side
    from openpyxl.utils import get_column_letter

    font = "Arial"
    head = PatternFill("solid", fgColor="17232D")
    rule = Border(bottom=Side(style="thin", color="D1D9E0"))
    wb = Workbook()

    def sheet(title, note, columns, rows, formats=None, first=False):
        ws = wb.active if first else wb.create_sheet()
        ws.title = title
        ws["A1"], ws["A2"] = title, note
        ws["A1"].font = Font(name=font, size=16, bold=True)
        ws["A2"].font = Font(name=font, size=10, color="59636E")
        for c, (name, width) in enumerate(columns, 1):
            cell = ws.cell(4, c, name)
            cell.font = Font(name=font, size=10, bold=True, color="FFFFFF")
            cell.fill = head
            cell.alignment = Alignment(vertical="center", wrap_text=True)
            ws.column_dimensions[get_column_letter(c)].width = width
        ws.row_dimensions[4].height = 32
        for r, row in enumerate(rows, 5):
            for c, v in enumerate(row, 1):
                cell = ws.cell(r, c, v)
                cell.font = Font(name=font, size=10)
                cell.border = rule
                cell.alignment = Alignment(vertical="top", wrap_text=isinstance(v, str) and not v.startswith("="))
                if formats and formats.get(c):
                    cell.number_format = formats[c]
        ws.freeze_panes = "B5"
        ws.sheet_view.showGridLines = False
        ws.auto_filter.ref = "A4:%s%d" % (get_column_letter(len(columns)), 4 + len(rows))
        ws.page_setup.orientation = "landscape"
        ws.page_setup.fitToWidth, ws.page_setup.fitToHeight = 1, 0
        ws.sheet_properties.pageSetUpPr.fitToPage = True
        return ws

    def chart(ws, title, cats, series, at, colors, number="General", low=None):
        c = BarChart()
        c.type, c.gapWidth, c.width, c.height = "bar", 60, 26, 1.6 + 0.75 * (cats.max_row - cats.min_row + 1)
        c.title = title
        for ref in series:
            c.add_data(ref, titles_from_data=True)
        c.set_categories(cats)
        for s, color in zip(c.series, colors):
            s.graphicalProperties.solidFill = color
        c.y_axis.number_format, c.y_axis.scaling.min = number, low
        c.x_axis.scaling.orientation = "maxMin"
        c.x_axis.delete = c.y_axis.delete = False
        c.roundedCorners = False
        c.title.overlay = False
        if len(series) > 1:
            c.legend.position, c.legend.overlay = "b", False
        else:
            c.legend = None
        ws.add_chart(c, at)

    # Overview: every figure is looked up from the other sheets.
    nr, nd = 4 + len(rates), 4 + len(differences)
    tests = pairs(results, "operations")
    nt = 4 + len(tests)
    q = "'Match rates'!"
    facts = [
        ("Files compared in the largest check", "=MAX(%sB5:B%d)" % (q, nr), "#,##0", "USD files in the OpenUSD repository"),
        ("Lowest agreement of any check", "=MIN(%sF5:F%d)" % (q, nr), "0.0%", "Identical, or refused by both"),
        ("Highest agreement of any check", "=MAX(%sF5:F%d)" % (q, nr), "0.0%", ""),
        ("Differences listed", "=COUNTA('Differences'!A5:A%d)" % nd, "#,##0", "Each file on the Differences sheet, once per check"),
        ("Benchmarks where USD-RUST is faster", "=COUNTIF(Benchmarks!F5:F%d,\">1\")" % nt, "0", ""),
        ("Benchmarks where Pixar's build is faster", "=COUNTIF(Benchmarks!F5:F%d,\"<1\")" % nt, "0", ""),
        ("Middle speed-up over all benchmarks", "=MEDIAN(Benchmarks!F5:F%d)" % nt, '0.00"x"', "Above 1 means USD-RUST is faster"),
        ("Pixar's build", "usd-core " + machine["usd-core"], None, "The official Python package, which wraps the C++ library"),
        ("Benchmark machine", "%s, %d cores" % (machine["cpu"], machine["cores"]), None, machine["system"]),
        ("Rust version", machine["rust"], None, ""),
    ]
    ws = sheet("Overview", "USD-RUST measured against Pixar's OpenUSD. Figures are calculated from the other sheets.",
               [("Measure", 44), ("Value", 44), ("Note", 58)], [(a, b, d) for a, b, _, d in facts], first=True)
    for r, (_, _, fmt, _) in enumerate(facts, 5):
        ws.cell(r, 2).alignment = Alignment(horizontal="left")
        if fmt:
            ws.cell(r, 2).number_format = fmt

    rows = [(r["check"], int(r["files"]), int(r["identical"]), int(r["refused_by_both"]), int(r["different"]),
             "=(C%d+D%d)/B%d" % (i, i, i)) for i, r in enumerate(rates, 5)]
    ws = sheet("Match rates", "Each file goes through both libraries and the results are compared as text. "
               "Stage and geometry checks look at the first 400 prims of a file.",
               [("Check", 44), ("Files", 11), ("Identical", 11), ("Refused by both", 12), ("Different", 11), ("Agreement", 12)],
               rows, {2: "#,##0", 3: "#,##0", 4: "#,##0", 5: "#,##0", 6: "0.0%"})
    chart(ws, "Files that differ", Reference(ws, min_col=1, min_row=5, max_row=nr),
          [Reference(ws, min_col=5, min_row=4, max_row=nr)], "H4", ["DC3C3D"])

    kinds = sorted({d["cause"] for d in differences}, key=lambda k: -sum(d["cause"] == k for d in differences))
    ws = sheet("Differences", "Every file that differs, once per check, and why. Causes are assigned by rule from the file and the difference.",
               [("Check", 44), ("File in the OpenUSD repository", 96), ("Result", 24), ("Cause", 56)],
               [(d["check"], d["file"], d["result"], d["cause"]) for d in differences])
    ws = sheet("Causes", "How often each cause occurs on the Differences sheet.", [("Cause", 60), ("Times", 12)],
               [(k, "=COUNTIF(Differences!D$5:D$%d,A%d)" % (nd, i)) for i, k in enumerate(kinds, 5)], {2: "0"})

    def bench(title, note, tests, prims):
        columns = [("Test", 44), ("Input (MB)", 11), ("Prims", 11), ("USD-RUST (ms)", 13), ("Pixar's build (ms)", 13),
                   ("Speed-up", 11), ("USD-RUST memory (MB)", 14), ("Pixar's memory (MB)", 14),
                   ("USD-RUST fastest (ms)", 14), ("USD-RUST slowest (ms)", 14), ("Pixar's fastest (ms)", 14), ("Pixar's slowest (ms)", 14)]
        rows = []
        for i, (t, p) in enumerate(tests.items(), 5):
            o, x = p["oxusd"], p["Pixar"]
            f = lambda r, k: float(r[k]) if r[k] else None
            rows.append((t, f(o, "input_mb"), int(o["prims"]) if o["prims"] else None, f(o, "median_ms"), f(x, "median_ms"),
                         "=E%d/D%d" % (i, i), f(o, "added_memory_mb"), f(x, "added_memory_mb"), f(o, "fastest_ms"),
                         f(o, "slowest_ms"), f(x, "fastest_ms"), f(x, "slowest_ms")))
        ms = "#,##0.0"
        ws = sheet(title, note, columns, rows, {2: "#,##0.0", 3: "#,##0", 4: ms, 5: ms, 6: '0.00"x"', 7: "#,##0", 8: "#,##0",
                                                9: ms, 10: ms, 11: ms, 12: ms})
        last = 4 + len(rows)
        chart(ws, "Median time (ms)", Reference(ws, min_col=1, min_row=5, max_row=last),
              [Reference(ws, min_col=c, min_row=4, max_row=last) for c in (4, 5)], "A%d" % (last + 3), ["F47230", "257DE0"], "#,##0")

    bench("Benchmarks", "Medians of 15 runs in three processes. Speed-up is Pixar's time divided by USD-RUST's: above 1 means USD-RUST is faster.",
          tests, False)
    bench("Scaling", "Opening a stage as the number of referenced buildings grows.", pairs(results, "scaling"), True)
    sheet("Coverage", "Ported: nearly all of it. Core: the parts that the rest of this library needs. Data only: values load, behavior does not.",
          [("Part of OpenUSD", 44), ("What it does", 22), ("Status", 14), ("Notes", 90)], COVERAGE)
    wb.save(os.path.join(ROOT, "docs", "usd-rust-report.xlsx"))


# --- readme ---------------------------------------------------------------

def fill(text, name, body):
    pattern = r"(<!-- %s -->\n).*?(<!-- /%s -->)" % (name, name)
    text, n = re.subn(pattern, lambda m: m[1] + body.strip() + "\n" + m[2], text, flags=re.S)
    assert n == 1, "no place for %s in the README" % name
    return text


MEMORY = """<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/memory-dark.svg">
  <img src="docs/charts/memory-light.svg" alt="Dot plot of peak memory for both libraries in fifteen tests. The numbers are in the table below." width="100%">
</picture>
"""


def readme(rates, results, machine):
    ms = lambda r: ("%.0f ms" if float(r["median_ms"]) >= 99.5 else "%.1f ms") % float(r["median_ms"])
    mb = lambda r: "%.0f MB" % float(r["added_memory_mb"]) if r["added_memory_mb"] else "not measured"
    match = ["| Check | Files | Identical | Refused by both | Different | Agreement |", "| :-- | --: | --: | --: | --: | --: |"]
    match += ["| %s | %s | %s | %s | %s | %.1f%% |" % (re.sub(r"\.usd\w", r"`\g<0>`", r["check"]), f"{int(r['files']):,}",
              f"{int(r['identical']):,}", r["refused_by_both"], r["different"], percent(r)) for r in rates]
    speed = ["| Test | USD-RUST | Pixar's build | Faster | Memory, USD-RUST | Memory, Pixar's |", "| :-- | --: | --: | :-- | --: | --: |"]
    for t, p in pairs(results, "operations").items():
        o, x = p["oxusd"], p["Pixar"]
        r = float(x["median_ms"]) / float(o["median_ms"])
        speed.append("| %s | %s | %s | %s | %s | %s |" % (
            t, ms(o), ms(x), "**USD-RUST, %s**" % times(r) if r > 1 else "Pixar's, %s" % times(1 / r),
            mb(o), mb(x)))
    tests = pairs(results, "operations").values()
    ahead = sum(float(p["oxusd"]["median_ms"]) < float(p["Pixar"]["median_ms"]) for p in tests)
    agreement = sorted(percent(r) for r in rates)
    headline = [("164 of 164", "of OpenUSD's own composition test scenes give the expected result"),
                ("%.1f%% to %.0f%%" % (agreement[0], agreement[-1]), "agreement with Pixar's build across the USD files in its repository"),
                ("%d of %d" % (ahead, len(tests)), "benchmarks run faster than Pixar's C++ build"),
                ("0", "dependencies, and no <code>unsafe</code> code")]
    path = os.path.join(ROOT, "README.md")
    text = open(path).read()
    rows = ['  <tr><td align="right"><b>%s</b></td><td>%s</td></tr>' % r for r in headline]
    text = fill(text, "headline", "<table>\n" + "\n".join(rows) + "\n</table>")
    text = fill(text, "match table", "\n" + "\n".join(match) + "\n")
    text = fill(text, "speed table", "\n" + "\n".join(speed) + "\n")
    operations = pairs(results, "operations")
    note = "Memory was not measured, which needs Linux."
    if has_memory(operations):
        more = sum(float(p["oxusd"]["added_memory_mb"]) > float(p["Pixar"]["added_memory_mb"]) for p in tests)
        note = MEMORY + "\nThis library needs more memory than Pixar's build in %d of %d tests." % (more, len(tests))
    text = fill(text, "memory", note)
    text = fill(text, "machine", "- **Machine:** %s, %d cores, %s. Rust %s, `usd-core` %s." % (
        re.sub(r"\((R|TM)\)|( \d+-Core)? Processor", "", machine["cpu"]), machine["cores"], machine["system"], machine["rust"], machine["usd-core"]))
    open(path, "w").write(text)


def main():
    for d in (DATA, CHARTS):
        os.makedirs(d, exist_ok=True)
    collect()
    rates = table(os.path.join(DATA, "match-rates.csv"))
    differences = table(os.path.join(DATA, "differences.csv"))
    results = table(os.path.join(ROOT, "benchmarks", "results.csv"))
    machine = json.load(open(os.path.join(ROOT, "benchmarks", "machine.json")))
    tests = pairs(results, "operations")
    for theme in THEMES:
        match_chart(rates, theme)
        speed_chart(tests, theme)
        if has_memory(tests):
            memory_chart(tests, theme)
        structure(theme)
    workbook(rates, differences, results, machine)
    readme(rates, results, machine)


if __name__ == "__main__":
    main()
