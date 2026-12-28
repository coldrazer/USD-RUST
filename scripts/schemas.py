#!/usr/bin/env python3
"""Refresh the bundled schema definitions from an OpenUSD checkout.

    schemas.py <path to OpenUSD>

Copies each library's generatedSchema.usda and condenses the type information
in its plugInfo.json into crates/stage/schemas/types.tsv, with columns:
identifier, C++ type, kind, base C++ types, types it applies to automatically.
"""
import glob
import json
import os
import re
import sys

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", "stage", "schemas")


def main():
    rows, libs = [], []
    for info in sorted(glob.glob(os.path.join(sys.argv[1], "pxr/usd/*/plugInfo.json"))):
        d = os.path.dirname(info)
        schema = os.path.join(d, "generatedSchema.usda")
        if not os.path.exists(schema):
            continue
        text = "\n".join(l for l in open(info) if not l.lstrip().startswith("#"))
        text = re.sub(r"@[A-Z_]+@", "x", text)
        for plugin in json.loads(text)["Plugins"]:
            for name, t in plugin.get("Info", {}).get("Types", {}).items():
                if "schemaKind" in t:
                    ident = t.get("alias", {}).get("UsdSchemaBase", name)
                    rows.append([ident, name, t["schemaKind"], ",".join(t.get("bases", [])),
                                 ",".join(t.get("apiSchemaAutoApplyTo", []))])
        lib = os.path.basename(d)
        libs.append(lib)
        with open(schema) as f, open(os.path.join(OUT, lib + ".usda"), "w") as o:
            o.write(f.read())
    with open(os.path.join(OUT, "types.tsv"), "w") as f:
        f.writelines("\t".join(r) + "\n" for r in sorted(rows))
    print("%d types from %s" % (len(rows), ", ".join(libs)))


if __name__ == "__main__":
    main()
