#!/usr/bin/env python3
"""Run one operation on every listed file with Pixar's usd-core.

    reference.py <mode> <file list> <output dir>

Writes <index>.txt per file, in the format `oxusd parity` uses.
Needs `pip install usd-core`.
"""
import os
import sys

# Make prototype numbering repeatable.
os.environ["USD_ASSIGN_PROTOTYPES_DETERMINISTICALLY"] = "1"

from pxr import Gf, Pcp, Sdf, Usd, UsdGeom  # noqa: E402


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


def flatten(path):
    stage = Usd.Stage.Open(path)
    return stage.Flatten(addSourceFileComment=False).ExportToString()


SKIP = {"typeName", "custom", "variability", "default", "timeSamples", "spline", "specifier"}


def put_metadata(spec, obj):
    for k, v in obj.GetAllMetadata().items():
        if k not in SKIP:
            try:
                spec.SetInfo(k, v)
            except Exception:  # noqa: BLE001 - not valid on this kind of spec
                pass


def probe_times(attr):
    t = attr.GetTimeSamples()
    if t:
        mid = [(t[0] + t[1]) / 2] if len(t) > 1 else []
        return sorted({t[0] - 1, t[0], t[len(t) // 2], t[-1], t[-1] + 1, *mid})
    return [0.0, 1.5, 10.0, 24.25] if attr.ValueMightBeTimeVarying() else [1.0]


def stage(path):
    """What a stage reports for every prim and property, recorded as a layer."""
    s = Usd.Stage.Open(path)
    out = Sdf.Layer.CreateAnonymous(".usda")
    everything = Usd.TraverseInstanceProxies(Usd.PrimAllPrimsPredicate)
    for i, prim in enumerate(Usd.PrimRange(s.GetPseudoRoot(), everything)):
        if i == 0:
            put_metadata(out.pseudoRoot, prim)
            continue
        if i > 400:
            break
        spec = Sdf.CreatePrimInLayer(out, prim.GetPath())
        spec.specifier = prim.GetSpecifier()
        if prim.GetTypeName():
            spec.typeName = prim.GetTypeName()
        put_metadata(spec, prim)
        flags = [n for n, f in (
            ("active", prim.IsActive()), ("loaded", prim.IsLoaded()), ("model", prim.IsModel()),
            ("group", prim.IsGroup()), ("component", prim.IsComponent()), ("defined", prim.IsDefined()),
            ("abstract", prim.IsAbstract()), ("instance", prim.IsInstance()), ("proxy", prim.IsInstanceProxy()),
            ("payload", prim.HasPayload())) if f]
        note = {"flags": " ".join(flags), "schemas": " ".join(prim.GetAppliedSchemas())}
        spec.SetInfo("customData", note)
        for prop in prim.GetProperties():
            name = prop.GetName()
            if isinstance(prop, Usd.Relationship):
                p = Sdf.RelationshipSpec(spec, name, prop.IsCustom())
                p.targetPathList.explicitItems = prop.GetTargets()
                put_metadata(p, prop)
                continue
            ty = prop.GetTypeName()
            if not ty:
                continue
            as_text = str(ty).startswith("asset")
            p = Sdf.AttributeSpec(spec, name, Sdf.ValueTypeNames.String if as_text else ty,
                                  prop.GetVariability(), prop.IsCustom())
            put_metadata(p, prop)
            if prop.GetConnections():
                p.connectionPathList.explicitItems = prop.GetConnections()

            def shown(v):
                if v is None or not as_text:
                    return v
                each = [v] if isinstance(v, Sdf.AssetPath) else list(v)
                return " ".join("%s|%s" % (a.path, a.resolvedPath) for a in each)

            authored = prop.HasAuthoredValue()
            note = {"authored": authored, "samples": len(prop.GetTimeSamples())}
            p.SetInfo("customData", note)
            try:
                v = shown(prop.Get())
                if v is not None:
                    p.default = v
                if authored:
                    for t in probe_times(prop):
                        v = shown(prop.Get(t))
                        out.SetTimeSample(p.path, t, Sdf.ValueBlock() if v is None else v)
            except Exception:  # noqa: BLE001 - value of the wrong type
                p.SetInfo("comment", "mismatch")
    return out.ExportToString()


def six(x):
    return "0" if abs(x) < 1e-7 else "%.6g" % x


def digest(ty, v):
    """A value's length and numbers added up, to compare without printing it."""
    if v is None:
        return "none"
    if not ty.isArray:
        v = [v]

    def flat(x):
        if isinstance(x, Gf.Quatd) or isinstance(x, Gf.Quatf) or isinstance(x, Gf.Quath):
            return [x.real, *x.imaginary]
        if isinstance(x, (bool, int, float)):
            return [float(x)]
        try:
            return [y for z in x for y in flat(z)] if not isinstance(x, str) else [float(len(x))]
        except TypeError:
            return [0.0]
    total = 0.0
    for i, x in enumerate(v):
        for j, y in enumerate(flat(x)):
            total += y * (1 + i % 7 + j)
    return "%d %.5g" % (len(v), total if abs(total) > 1e-5 else 0)


def geom(path):
    """Transforms, visibility, purpose and bounds of every prim."""
    s = Usd.Stage.Open(path)
    start = s.GetStartTimeCode() if s.HasAuthoredTimeCodeRange() else 1.0
    purposes = [UsdGeom.Tokens.default_, UsdGeom.Tokens.render, UsdGeom.Tokens.proxy, UsdGeom.Tokens.guide]
    out = []
    for time in (Usd.TimeCode.Default(), Usd.TimeCode(start + 0.5)):
        out.append("time " + ("default" if time.IsDefault() else six(time.GetValue())))
        xforms = UsdGeom.XformCache(time)
        boxes = UsdGeom.BBoxCache(time, purposes)
        everything = Usd.TraverseInstanceProxies(Usd.PrimAllPrimsPredicate)
        for i, prim in enumerate(Usd.PrimRange(s.GetPseudoRoot(), everything)):
            if i > 400:
                break
            m = xforms.GetLocalToWorldTransform(prim)
            line = "%s [%s]" % (prim.GetPath(), " ".join(six(m[r][c]) for r in range(4) for c in range(3)))
            image = UsdGeom.Imageable(prim)
            if image:
                line += " %s %s" % (image.ComputePurpose(), image.ComputeVisibility(time))
            if prim.IsActive() and prim.IsDefined() and not prim.IsAbstract():
                b = boxes.ComputeWorldBound(prim).ComputeAlignedRange()
                line += " empty" if b.IsEmpty() else " (%s)" % " ".join(
                    six(x) for x in (*b.GetMin(), *b.GetMax()))
            out.append(line)
            found = UsdGeom.PrimvarsAPI(prim).FindPrimvarsWithInheritance()
            for v in sorted(found, key=lambda v: v.GetPrimvarName()):
                name, ty, interpolation, size = v.GetDeclarationInfo()
                try:
                    value = v.ComputeFlattened(time)
                except Exception:  # noqa: BLE001 - raised for indices without a value
                    value = None
                out.append("  %s %s %s %d <%s> %s" % (
                    name, ty, interpolation, size, v.GetAttr().GetPrim().GetPath(), digest(ty, value)))
    return "\n".join(out) + "\n"


MODES = {"geom": geom, "stage": stage, "usda": usda, "layer": layer, "pcp": pcp, "flatten": flatten}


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
