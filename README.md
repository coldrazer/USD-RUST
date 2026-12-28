# USD-RUST

The core of [OpenUSD](https://github.com/PixarAnimationStudios/OpenUSD),
rewritten in Rust. No C++, no FFI, no `unsafe`, and no dependencies outside
the standard library.

It reads and writes USD files, composes layers into stages, and answers
questions about prims, values over time and geometry. It does not render: see
[what is missing](#what-is-missing).

## Command line

```console
$ cargo install --path crates/tools
$ oxusd info shot.usd
$ oxusd tree shot.usd -p
$ oxusd get shot.usd /World/Ball.radius -t 12
$ oxusd cat model.usdc -o model.usda
$ oxusd flatten shot.usd -o shot_flat.usdc
$ oxusd bounds shot.usd /World
$ oxusd check assets/*.usd
$ oxusd pack model.usdz model.usdc textures/wood.png
$ oxusd compose shot.usd
```

`check` exits with an error when a file is missing, an arc cannot be composed
or a mesh is broken, so it works in build scripts.

## Library

```rust
use oxusd_geom::Geometry;
use oxusd_sdf::Path;
use oxusd_stage::Stage;

let mut stage = Stage::in_memory(); // or Stage::open("shot.usd")?
stage.edit(|e| {
    e.define("/World", "Xform")?;
    e.define("/World/Ball", "Sphere")?;
    e.set_at("/World/Ball.radius", 0.0, 1.0)?;
    e.set_at("/World/Ball.radius", 10.0, 3.0)
})?;

for prim in stage.prims() {
    println!("{} is a {}", prim.path(), prim.type_name());
}
let ball = stage.prim(&Path::new("/World/Ball")).unwrap();
assert_eq!(ball.get("radius", 5.0).unwrap().as_f64(), Some(2.0));

let bounds = Geometry::at(5.0).world_bound(&ball, &["default"]);
assert_eq!(bounds.aligned_range().max, [2.0, 2.0, 2.0]);

let text = oxusd_sdf::write_usda(&stage.root_layer().data());
assert!(text.starts_with("#usda 1.0"));
# Ok::<(), String>(())
```

| Crate | Ports | Holds |
| --- | --- | --- |
| `oxusd-gf` | `gf` | Vectors, matrices, quaternions, half floats, boxes |
| `oxusd-sdf` | `sdf`, `vt`, `ts`, `ar` | Paths, values, layers, splines, asset lookup, and the `.usda`, `.usdc` and `.usdz` formats |
| `oxusd-pcp` | `pcp` | Composition: sublayers, references, payloads, inherits, specializes, variants, relocates |
| `oxusd-stage` | `usd` | Stages, prims, properties, schemas, value clips, instancing, flattening, editing |
| `oxusd-geom` | `usdGeom` | Transforms, visibility, purpose, bounds, primvars, meshes |
| `oxusd-tools` | `usdcat`, `usdtree` and others | The `oxusd` command |

## How closely it matches

Every USD file in the OpenUSD repository goes through both this code and
Pixar's own build (`usd-core` 26.11), and the results are compared as text. A
file counts as a match when both give exactly the same answer or both refuse
it. Stage and geometry checks look at the first 400 prims of each file.

| Check | Files | Identical | Rejected by both | Mismatched | Agreement |
| --- | --- | --- | --- | --- | --- |
| Read and rewrite `.usda` | 2592 | 2452 | 132 | 8 | 99.69% |
| Read `.usdc` | 121 | 112 | 9 | 0 | 100.00% |
| Read `.usdz` | 60 | 52 | 8 | 0 | 100.00% |
| Read `.usdc` that Pixar's build wrote | 2458 | 2446 | 7 | 5 | 99.80% |
| Pixar's build reads `.usdc` written here | 2592 | 2447 | 132 | 13 | 99.50% |
| Pixar's build reads `.usdz` written here | 2592 | 2447 | 132 | 13 | 99.50% |
| Compose every prim | 2773 | 2599 | 145 | 29 | 98.95% |
| Flatten | 2773 | 2573 | 149 | 51 | 98.16% |
| Query a stage: types, metadata, values | 2773 | 2567 | 145 | 61 | 97.80% |
| Geometry: transforms, bounds, primvars | 2773 | 2570 | 145 | 58 | 97.91% |

Composition is also checked against the results that the OpenUSD repository
expects of itself: all 164 scenes and 1,598 prims match. Five more scenes need
non-default legacy settings and are skipped.

What still differs:

- **Composition, flattening and stage queries**: mostly the versions being
  compared. The test files come from the development branch (27.02), whose
  instancing, composition and schemas have changed since the 26.11 release. This
  code follows the development branch. Splines in value clips are a real gap.
- **Geometry**: 33 of the 58 files have skeletons, whose bounds are not computed
  here.
- **Files written here**: the few differences are splines with loops, and values
  that Pixar's binary format cannot hold either, such as display units.

To run all of it yourself, offline once the package is installed:

```console
$ pip install usd-core==26.11
$ git clone --depth 1 https://github.com/PixarAnimationStudios/OpenUSD
$ scripts/verify.sh OpenUSD
```

| Script | Does |
| --- | --- |
| `scripts/verify.sh <OpenUSD>` | Builds, tests, and runs every comparison |
| `scripts/check.sh <mode> <list> --show 10` | Runs one comparison and prints differences |
| `scripts/museum.py <OpenUSD>` | Checks composition against the repository's expected results |
| `scripts/schemas.py <OpenUSD>` | Refreshes the bundled schemas from a newer checkout |

## What is missing

Not ported at all:

- Rendering: Hydra, Storm, `usdview` and everything under `pxr/imaging` and
  `pxr/usdImaging`.
- `exec` (computed values), plugins, Python bindings, and other file formats
  such as Alembic, Draco and MaterialX.
- The behaviour of schemas beyond geometry, such as skinning, shading networks
  and physics. Their prims, properties and fallback values do load.

Partly ported:

- An edit recomposes the whole stage. Pixar's updates only what changed.
- Values that come from splines inside value clips are not interpolated across
  clips or included when flattening.
- Bounds of skeletons and skinned models are empty unless the file stores an
  extent. Point instancers are placed without using velocities.
- Dynamic file formats, permissions, symmetry and custom schemas are not
  supported.

## Licence

This is a derivative work of OpenUSD, copyright Pixar, used under the
[Tomorrow Open Source Technology License 1.0](LICENSE-OpenUSD.txt), with its
[notice](NOTICE.txt). That licence is Apache 2.0 with a different trademark
section. The repository's own [LICENSE](LICENSE) is Apache 2.0.

This project is not affiliated with or endorsed by Pixar.
