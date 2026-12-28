<p align="center">
  <img src="docs/banner.jpg" alt="USD-RUST: read, compose and measure 3D scenes in pure Rust" width="100%">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-1.82%2B-e5895a?style=flat-square&labelColor=17232d" alt="Rust 1.82 or newer">
  <img src="https://img.shields.io/badge/dependencies-none-2a9d8f?style=flat-square&labelColor=17232d" alt="No dependencies">
  <img src="https://img.shields.io/badge/unsafe%20code-none-2a9d8f?style=flat-square&labelColor=17232d" alt="No unsafe code">
  <a href="#license"><img src="https://img.shields.io/badge/license-Apache%202.0%20%2B%20TOST%201.0-5b7083?style=flat-square&labelColor=17232d" alt="Apache 2.0 and TOST 1.0"></a>
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#accuracy">Accuracy</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#whats-inside">What's inside</a> ·
  <a href="#limits">Limits</a> ·
  <a href="docs/usd-rust-report.xlsx">Workbook</a>
</p>

USD-RUST is the core of [OpenUSD](https://github.com/PixarAnimationStudios/OpenUSD),
Pixar's scene description system, rewritten in Rust. It reads and writes `.usda`,
`.usdc` and `.usdz`, composes layers into stages, and answers questions about
prims, values over time and geometry. There is no C++ underneath. It does not
render: see [limits](#limits).

<!-- headline -->
<table>
  <tr><td align="right"><b>164 of 164</b></td><td>of OpenUSD's own composition test scenes give the expected result</td></tr>
  <tr><td align="right"><b>97.8% to 100%</b></td><td>agreement with Pixar's build across the USD files in its repository</td></tr>
  <tr><td align="right"><b>10 of 15</b></td><td>benchmarks run faster than Pixar's C++ build</td></tr>
  <tr><td align="right"><b>0</b></td><td>dependencies, and no <code>unsafe</code> code</td></tr>
</table>
<!-- /headline -->

## Get started

You need Rust 1.82 or newer.

```console
$ git clone https://github.com/coldrazer/USD-RUST
$ cd USD-RUST
$ cargo install --path crates/tools
```

That installs one command, `oxusd`:

| Command | Does |
| :-- | :-- |
| `oxusd info shot.usd` | Summarizes a stage |
| `oxusd tree shot.usd -p` | Lists prims and properties |
| `oxusd get shot.usd /World/Ball.radius -t 12` | Reads a value at a time |
| `oxusd cat model.usdc -o model.usda` | Converts text and binary |
| `oxusd flatten shot.usd -o flat.usdc` | Merges all layers into one |
| `oxusd bounds shot.usd /World` | Measures bounding boxes |
| `oxusd check assets/*.usd` | Finds missing files and errors |
| `oxusd pack model.usdz model.usdc wood.png` | Makes a package |
| `oxusd compose shot.usd` | Shows where each value comes from |

`check` looks for missing files, composition errors and broken meshes. It exits with
an error when it finds any, so it works in build scripts.

### As a library

```rust
use oxusd_geom::Geometry;
use oxusd_sdf::Path;
use oxusd_stage::Stage;

fn main() -> Result<(), String> {
    let mut stage = Stage::in_memory(); // or Stage::open("shot.usd")?
    stage.edit(|e| {
        e.define("/World", "Xform")?;
        e.define("/World/Ball", "Sphere")?;
        e.set_at("/World/Ball.radius", 0.0, 1.0)?;
        e.set_at("/World/Ball.radius", 10.0, 3.0)
    })?;

    let ball = stage.prim(&Path::new("/World/Ball")).unwrap();
    assert_eq!(ball.get("radius", 5.0).unwrap().as_f64(), Some(2.0));

    let bounds = Geometry::at(5.0).world_bound(&ball, &["default"]);
    assert_eq!(bounds.aligned_range().max, [2.0, 2.0, 2.0]);

    let text = oxusd_sdf::write_usda(&stage.root_layer().data());
    assert!(text.starts_with("#usda 1.0"));
    Ok(())
}
```

This example runs as part of the test suite.

## Accuracy

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/match-dark.svg">
  <img src="docs/charts/match-light.svg" alt="Bar chart of how many files give the same answer in both libraries, for ten checks. The numbers are in the table below." width="100%">
</picture>

Every USD file in the OpenUSD repository goes through this code and through
Pixar's build (`usd-core` 26.11). The results are compared as text, so a single
different digit counts as a difference. Stage and geometry checks look at the
first 400 prims of each file.

Composition is also held to the results that OpenUSD expects of itself: all 164
scenes and 1,598 prims match. Five more scenes need legacy settings and are
skipped.

<details>
<summary><b>The numbers, and what still differs</b></summary>

<!-- match table -->
| Check | Files | Identical | Refused by both | Different | Agreement |
| :-- | --: | --: | --: | --: | --: |
| Read and rewrite `.usda` | 2,592 | 2,452 | 132 | 8 | 99.7% |
| Read `.usdc` | 121 | 112 | 9 | 0 | 100.0% |
| Read `.usdz` | 60 | 52 | 8 | 0 | 100.0% |
| Read `.usdc` that Pixar's build wrote | 2,458 | 2,446 | 7 | 5 | 99.8% |
| Pixar's build reads `.usdc` written here | 2,592 | 2,447 | 132 | 13 | 99.5% |
| Pixar's build reads `.usdz` written here | 2,592 | 2,447 | 132 | 13 | 99.5% |
| Compose every prim | 2,773 | 2,599 | 145 | 29 | 99.0% |
| Flatten | 2,773 | 2,575 | 149 | 49 | 98.2% |
| Query a stage: types, metadata, values | 2,773 | 2,567 | 145 | 61 | 97.8% |
| Geometry: transforms, bounds, primvars | 2,773 | 2,570 | 145 | 58 | 97.9% |
<!-- /match table -->

- **Version differences.** The files come from OpenUSD's development branch
  (27.02), which has changed composition, instancing and schemas since the 26.11
  release. This code follows the development branch. Most differences in
  composition come from this.
- **Pixar's build varies.** In a few scenes with instances its own answer changes
  from run to run, so counts can move by a file or two. This code gives the same
  answer every time.
- **Skeletons.** 33 of the geometry differences are files with skeletons, whose
  bounds are not computed here.
- **Splines in value clips** are not carried through flattening.

Every file that differs is listed with its cause in
[`docs/data/differences.csv`](docs/data/differences.csv) and in the
[workbook](docs/usd-rust-report.xlsx).

</details>

## Benchmarks

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/speed-dark.svg">
  <img src="docs/charts/speed-light.svg" alt="Bar chart of speed relative to Pixar's build for fifteen tests. The numbers are in the table below." width="100%">
</picture>

Opening a binary file is the clear loss. Pixar's build reads arrays only when
something asks for them, while this library reads the whole file up front. When
all the data is needed, as in converting to text, the two are close. Reading text
files made mostly of large arrays is slower too; how much depends on the
machine.

<!-- memory -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/memory-dark.svg">
  <img src="docs/charts/memory-light.svg" alt="Dot plot of peak memory for both libraries in fifteen tests. The numbers are in the table below." width="100%">
</picture>

This library needs more memory than Pixar's build in 13 of 15 tests.
<!-- /memory -->

<details>
<summary><b>The numbers, and how they were measured</b></summary>

<!-- speed table -->
| Test | USD-RUST | Pixar's build | Faster | Memory, USD-RUST | Memory, Pixar's |
| :-- | --: | --: | :-- | --: | --: |
| Read text, 2,458 files from OpenUSD | 955 ms | 1011 ms | **USD-RUST, 1.1×** | 112 MB | 67 MB |
| Read text, large meshes | 3665 ms | 1173 ms | Pixar's, 3.1× | 141 MB | 151 MB |
| Read text, animation | 72.6 ms | 207 ms | **USD-RUST, 2.9×** | 60 MB | 42 MB |
| Open binary, large meshes | 5.6 ms | 0.4 ms | Pixar's, 15× | 45 MB | 4 MB |
| Open binary, animation | 20.2 ms | 2.9 ms | Pixar's, 7.0× | 54 MB | 6 MB |
| Text to binary, large meshes | 3927 ms | 1272 ms | Pixar's, 3.1× | 141 MB | 151 MB |
| Text to binary, animation | 440 ms | 467 ms | **USD-RUST, 1.1×** | 132 MB | 74 MB |
| Binary to text, large meshes | 1444 ms | 1527 ms | **USD-RUST, 1.1×** | 233 MB | 27 MB |
| Binary to text, animation | 284 ms | 386 ms | **USD-RUST, 1.4×** | 77 MB | 12 MB |
| Open stage, 2,000 references | 378 ms | 396 ms | **USD-RUST, 1.0×** | 113 MB | 46 MB |
| Open stage, 20,000 instances | 632 ms | 951 ms | **USD-RUST, 1.5×** | 161 MB | 97 MB |
| Flatten, 2,000 references | 1333 ms | 2556 ms | **USD-RUST, 1.9×** | 286 MB | 68 MB |
| Flatten, 20,000 instances | 1329 ms | 875 ms | Pixar's, 1.5× | 77 MB | 19 MB |
| World bounds, 2,000 references | 409 ms | 455 ms | **USD-RUST, 1.1×** | 119 MB | 60 MB |
| World bounds, 20,000 instances | 320 ms | 410 ms | **USD-RUST, 1.3×** | 48 MB | 34 MB |
<!-- /speed table -->

<!-- machine -->
- **Machine:** AMD EPYC 9D25, 4 cores, Linux. Rust 1.99.1, `usd-core` 26.11.
<!-- /machine -->
- **Other machines** will give other numbers. Pixar's build uses several threads
  for some of this and should gain from more cores; this library uses one.
- **Method:** three fresh processes for each library, taking turns, with six runs
  in each. The first run in each process is dropped, and the table shows the
  median of the other fifteen.
- **Pixar's side** is timed through the official Python package. Each test is one
  or two calls into the C++ library, so Python adds almost nothing. The test that
  reads 2,458 files makes one call for each file.
- **Scenes** are written by [`benchmarks/scenes.py`](benchmarks/scenes.py): 40
  meshes of 22,500 points, 1,000 prims with 240 samples each, and cities of up to
  8,000 referenced buildings. Opening a city takes both libraries time in
  proportion to its size.

Raw results: [`benchmarks/results.csv`](benchmarks/results.csv).

</details>

## What's inside

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/structure-dark.svg">
  <img src="docs/charts/structure-light.svg" alt="Files are read by oxusd-sdf, composed by oxusd-pcp, presented by oxusd-stage, measured by oxusd-geom and used by the oxusd command. All build on oxusd-gf." width="100%">
</picture>

| Crate | Ports | Holds |
| :-- | :-- | :-- |
| [`oxusd-gf`](crates/gf) | `gf` | Vectors, matrices, quaternions, boxes |
| [`oxusd-sdf`](crates/sdf) | `sdf`, `vt`, `ts`, `ar` | Paths, values, layers, file formats |
| [`oxusd-pcp`](crates/pcp) | `pcp` | References, variants, payloads, relocates |
| [`oxusd-stage`](crates/stage) | `usd` | Prims, values over time, instancing, editing |
| [`oxusd-geom`](crates/geom) | `usdGeom` | Transforms, bounds, primvars, meshes |
| [`oxusd-tools`](crates/tools) | `usdcat` and others | The `oxusd` command |

## Limits

**Not ported:** rendering (Hydra, Storm, `usdview` and the rest of `imaging` and
`usdImaging`), computed values (`exec`), plugins, Python bindings, and other file
formats such as Alembic, Draco and MaterialX.

**Partly ported:**

- An edit recomposes the whole stage. Pixar's build updates only what changed.
- Schemas other than geometry load with their properties and fallback values, but
  without behavior such as skinning, shading networks or physics.
- Skeletons and skinned models have no bounds unless the file stores an extent,
  and point instancers ignore velocities.
- Splines inside value clips are not interpolated across clips or flattened.
- Dynamic file formats, permissions, symmetry and custom schemas are not
  supported.

The [workbook](docs/usd-rust-report.xlsx) has a sheet that goes through OpenUSD
part by part.

## Check it yourself

```console
$ pip install usd-core==26.11
$ scripts/verify.sh
```

That downloads OpenUSD at the commit used here
([`c906570`](https://github.com/PixarAnimationStudios/OpenUSD/commit/c90657089762f2031ee24a0f253b545c18c53840)),
builds and tests this code, compares every file, and says whether the results
agree with the ones published on this page. To use another checkout, give its
path. The rest runs offline:

```console
$ pip install openpyxl
$ python3 benchmarks/run.py        # measure both libraries
$ python3 scripts/report.py        # rebuild the charts, workbook and tables
```

| Script | Does |
| :-- | :-- |
| [`scripts/verify.sh`](scripts/verify.sh) | Builds, tests and runs every comparison |
| [`scripts/confirm.py`](scripts/confirm.py) | Compares the last run with the published numbers |
| [`scripts/check.sh`](scripts/check.sh) | Runs one comparison and prints the differences |
| [`scripts/museum.py`](scripts/museum.py) | Checks composition against OpenUSD's expected results |
| [`scripts/schemas.py`](scripts/schemas.py) | Refreshes the bundled schemas from a newer OpenUSD |
| [`benchmarks/run.py`](benchmarks/run.py) | Measures speed and memory |
| [`scripts/report.py`](scripts/report.py) | Rebuilds the charts, the workbook and the tables above |

## License

This is a derivative work of OpenUSD, copyright Pixar, used under the
[Tomorrow Open Source Technology License 1.0](LICENSE-OpenUSD.txt), with its
[notice](NOTICE.txt). That license is Apache 2.0 with a different trademark
section. The repository's own [LICENSE](LICENSE) is Apache 2.0.

This project is not affiliated with or endorsed by Pixar. The banner art was
generated with AI.
