#!/usr/bin/env python3
"""Write the benchmark scenes. The same input always gives the same files.

    scenes.py <output dir>
"""
import math
import os
import sys

HEAD = '#usda 1.0\n(\n    defaultPrim = "World"\n    upAxis = "Y"\n    metersPerUnit = 0.01%s\n)\n\n'


def rows(items, fmt):
    return "[" + ", ".join(fmt % i for i in items) + "]"


def grid(n, phase):
    """An n by n sheet of quads with a ripple through it."""
    points, normals, uvs = [], [], []
    for z in range(n):
        for x in range(n):
            a = 0.31 * x + 0.17 * z + phase
            points.append((x * 0.25, math.sin(a), z * 0.25))
            normals.append((-math.cos(a) * 0.3, 0.9, 0.1 * math.sin(a)))
            uvs.append((x / (n - 1), z / (n - 1)))
    faces = [i for z in range(n - 1) for x in range(n - 1)
             for i in (z * n + x, z * n + x + 1, (z + 1) * n + x + 1, (z + 1) * n + x)]
    return points, normals, uvs, faces


def mesh(name, n, phase, indent="    "):
    p, nm, uv, f = grid(n, phase)
    lo = tuple(min(c) for c in zip(*p))
    hi = tuple(max(c) for c in zip(*p))
    body = [
        "float3[] extent = " + rows([lo, hi], "(%.6g, %.6g, %.6g)"),
        "int[] faceVertexCounts = " + rows([4] * ((n - 1) ** 2), "%d"),
        "int[] faceVertexIndices = " + rows(f, "%d"),
        "normal3f[] normals = " + rows(nm, "(%.6g, %.6g, %.6g)"),
        "point3f[] points = " + rows(p, "(%.6g, %.6g, %.6g)"),
        "texCoord2f[] primvars:st = " + rows(uv, "(%.6g, %.6g)") + ' (\n%s        interpolation = "vertex"\n%s    )' % (indent, indent),
    ]
    inner = "".join("%s    %s\n" % (indent, b) for b in body)
    return '%sdef Mesh "%s"\n%s{\n%s%s}\n' % (indent, name, indent, inner, indent)


def heavy_meshes(f):
    """40 meshes of 22,500 points: nearly all of the file is arrays."""
    f.write(HEAD % "")
    f.write('def Xform "World"\n{\n')
    for i in range(40):
        f.write(mesh("Sheet_%d" % i, 150, i * 0.7) + "\n")
    f.write("}\n")


def animation(f):
    """1,000 moving prims with 240 samples each."""
    f.write(HEAD % "\n    startTimeCode = 1\n    endTimeCode = 240")
    f.write('def Xform "World"\n{\n')
    for i in range(1000):
        f.write('    def Cube "Mover_%d"\n    {\n        double size = %g\n' % (i, 1 + i % 5))
        f.write("        double3 xformOp:translate.timeSamples = {\n")
        for t in range(1, 241):
            a = 0.05 * t + i
            f.write("            %d: (%.8g, %.8g, %.8g),\n" % (t, math.cos(a) * i, math.sin(a) * 3, t * 0.1))
        f.write('        }\n        uniform token[] xformOpOrder = ["xformOp:translate"]\n    }\n\n')
    f.write("}\n")


def building(f):
    """An asset with a variant set, looks and twenty parts."""
    f.write(HEAD % "")
    f.write('class "_class_Building"\n{\n}\n\n')
    f.write('def Xform "World" (\n    inherits = </_class_Building>\n    kind = "component"\n'
            '    variants = {\n        string look = "brick"\n    }\n    prepend variantSets = "look"\n)\n{\n')
    f.write('    def Scope "Looks"\n    {\n')
    for m in range(3):
        f.write('        def Material "Mat_%d"\n        {\n            token outputs:surface.connect = '
                '</World/Looks/Mat_%d/Shader.outputs:surface>\n\n            def Shader "Shader"\n            {\n'
                '                uniform token info:id = "UsdPreviewSurface"\n'
                '                color3f inputs:diffuseColor = (0.%d, 0.4, 0.5)\n                token outputs:surface\n'
                '            }\n        }\n\n' % (m, m, m + 2))
    f.write('    }\n\n    def Xform "Geom"\n    {\n')
    for i in range(20):
        f.write('        def Cube "Part_%d"\n        {\n            double size = 1\n            rel material:binding = '
                '</World/Looks/Mat_%d>\n            double3 xformOp:translate = (%d, %d, %d)\n'
                '            uniform token[] xformOpOrder = ["xformOp:translate"]\n        }\n\n'
                % (i, i % 3, i % 4, i // 4, i % 3))
    f.write('    }\n    variantSet "look" = {\n')
    for v, c in (("brick", 0.7), ("glass", 0.2)):
        f.write('        "%s" {\n            over "Geom"\n            {\n                color3f[] primvars:displayColor = '
                '[(%g, 0.3, 0.3)]\n            }\n        }\n' % (v, c))
    f.write("    }\n}\n")


def city(f, count, instanceable):
    f.write(HEAD % "")
    f.write('def Xform "World"\n{\n')
    for i in range(count):
        f.write('    def "Building_%d" (\n%s        prepend references = @./building.usda@\n%s    )\n    {\n'
                '        double3 xformOp:translate = (%d, 0, %d)\n'
                '        uniform token[] xformOpOrder = ["xformOp:translate"]\n    }\n\n'
                % (i, "        instanceable = true\n" if instanceable else "",
                   '        variants = {\n            string look = "glass"\n        }\n' if i % 2 else "",
                   (i % 100) * 6, (i // 100) * 6))
    f.write("}\n")


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    for name, write in (
        ("meshes", heavy_meshes),
        ("animation", animation),
        ("building", building),
        ("city", lambda f: city(f, 2000, False)),
        *[("city_%d" % n, lambda f, n=n: city(f, n, False)) for n in (500, 1000, 4000, 8000)],
        ("instances", lambda f: city(f, 20000, True)),
    ):
        path = os.path.join(out, name + ".usda")
        with open(path, "w") as f:
            write(f)
        print("%-10s %6.1f MB" % (name, os.path.getsize(path) / 1e6))


if __name__ == "__main__":
    main()
