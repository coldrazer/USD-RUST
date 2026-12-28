#!/usr/bin/env python3
"""Run one operation on every listed file with Pixar's usd-core.

    reference.py <mode> <file list> <output dir>

Writes <index>.txt per file, in the format `oxusd parity` uses.
Needs `pip install usd-core`.
"""
import os
import sys

from pxr import Pcp, Sdf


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


def num(x):
    return "%.9g" % x


def map_text(expr):
    f = expr.Evaluate()
    offset = f.timeOffset
    text = " ".join("%s->%s" % (a, b) for a, b in sorted(f.sourceToTargetMap.items()))
    if not offset.IsIdentity():
        text += " offset=%s scale=%s" % (num(offset.offset), num(offset.scale))
    return text


def walk(node):
    yield node
    for child in node.children:
        yield from walk(child)


def pcp(path):
    """Composition of every prim: contributing nodes, children, properties."""
    root = Sdf.Layer.FindOrOpen(path)
    if not root:
        raise RuntimeError("failed to open")
    base = os.path.dirname(path) + "/"
    cache = Pcp.Cache(Pcp.LayerStackIdentifier(root), usd=True)
    cache.SetVariantFallbacks({"standin": ["render"]})
    stack, _ = cache.ComputeLayerStack(Pcp.LayerStackIdentifier(root))

    def short(layer):
        return layer.identifier.replace(base, "").split(":SDF_FORMAT_ARGS:")[0]

    out = ["layers " + " ".join(
        "%s(%s,%s)" % (short(l), num(o.offset), num(o.scale))
        for l, o in zip(stack.layers, stack.layerOffsets))]
    todo = [Sdf.Path("/")]
    count = 0
    while todo and count < 20000:
        count += 1
        prim = todo.pop()
        index, errors = cache.ComputePrimIndex(prim)
        if index.hasAnyPayloads:
            cache.RequestPayloads([prim], [])
            index, errors = cache.ComputePrimIndex(prim)
        lines = [str(prim) + (" instance" if index.IsInstanceable() else "")]
        for node in walk(index.rootNode):
            if node.hasSpecs and node.CanContributeSpecs():
                layers = [short(l) for l in node.layerStack.layers if l.GetObjectAtPath(node.path)]
                lines.append("  %s %s<%s> %s" % (
                    node.arcType.displayName, ",".join(layers), node.path, map_text(node.mapToRoot)))
        names, banned = index.ComputePrimChildNames()
        props = index.ComputePrimPropertyNames()
        lines.append("  children " + " ".join(names))
        if banned:
            lines.append("  prohibited " + " ".join(sorted(banned)))
        lines.append("  properties " + " ".join(props))
        out.append("\n".join(lines))
        todo.extend(prim.AppendChild(n) for n in reversed(names))
    return "\n\n".join(out) + "\n"


MODES = {"usda": usda, "layer": layer, "pcp": pcp}


def save(out, i, text):
    with open(os.path.join(out, "%d.txt" % i), "w", errors="surrogateescape", newline="") as f:
        f.write(text)


def one(mode, path, out, i):
    try:
        if mode == "to-usdc":
            return to_usdc(path, os.path.join(out, "%d.usdc" % i))
        text = MODES[mode](path)
    except Exception as e:  # noqa: BLE001 - any failure is a result here
        if mode == "to-usdc":
            return
        text = "ERROR %s\n" % str(e).replace("\n", " ")
    save(out, i, text)


def main():
    mode, listing, out = sys.argv[1:4]
    os.makedirs(out, exist_ok=True)
    # Expected failures are part of the comparison, so keep stderr quiet.
    os.dup2(os.open(os.devnull, os.O_WRONLY), 2)
    for i, path in enumerate(open(listing).read().splitlines()):
        # One process per file, since a few malformed files crash the library.
        pid = os.fork()
        if pid == 0:
            one(mode, path, out, i)
            os._exit(0)
        if os.waitpid(pid, 0)[1] != 0 and mode != "to-usdc":
            save(out, i, "ERROR the reference crashed\n")


if __name__ == "__main__":
    main()
