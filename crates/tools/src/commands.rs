//! Commands for looking at and converting files.

use oxusd_geom::{Geometry, Mesh};
use oxusd_sdf::{Layer, LayerStore, Path, Token, Value};
use oxusd_stage::{Prim, Property, Stage, Time};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path as FilePath;

pub type Output = Result<String, String>;

/// Arguments split into plain ones and options.
#[derive(Default)]
pub struct Args {
    pub plain: Vec<String>,
    out: Option<String>,
    time: Option<f64>,
    properties: bool,
}

impl Args {
    pub fn parse(args: &[String]) -> Result<Args, String> {
        let mut r = Args::default();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = || it.next().ok_or(format!("{a} needs a value"));
            match a.as_str() {
                "-o" | "--out" => r.out = Some(value()?.clone()),
                "-t" | "--time" => r.time = Some(value()?.parse().map_err(|_| "--time takes a number")?),
                "-p" | "--properties" => r.properties = true,
                _ if a.starts_with('-') && a.len() > 1 => return Err(format!("unknown option {a}")),
                _ => r.plain.push(a.clone()),
            }
        }
        Ok(r)
    }
    fn file(&self) -> Result<&str, String> {
        self.plain.first().map(String::as_str).ok_or("no file given".into())
    }
    fn time(&self) -> Time {
        self.time.map_or(Time::Default, Time::At)
    }
}

fn absolute(file: &str) -> Result<String, String> {
    Ok(std::path::absolute(file).map_err(|e| format!("{file}: {e}"))?.display().to_string())
}

/// Print a layer, or write it in the format its new name calls for.
fn emit(layer: &Layer, out: Option<&str>) -> Output {
    let Some(out) = out else { return Ok(oxusd_sdf::write_usda(&layer.data())) };
    if out.ends_with(".usdz") {
        return Err("use `oxusd pack` to make a .usdz".into());
    }
    oxusd_sdf::save_layer(&layer.data(), out)?;
    Ok(String::new())
}

pub fn cat(a: &Args) -> Output {
    let layer = LayerStore::default().open(&absolute(a.file()?)?)?;
    emit(&layer, a.out.as_deref())
}

pub fn flatten(a: &Args) -> Output {
    let stage = Stage::open(a.file()?)?;
    report(&stage);
    emit(&stage.flatten(), a.out.as_deref())
}

fn report(stage: &Stage) {
    for e in stage.composition_errors() {
        eprintln!("warning: {e}");
    }
}

fn describe(p: &Prim) -> String {
    let mut s = String::from(p.name());
    if !p.type_name().is_empty() {
        let _ = write!(s, " ({})", p.type_name());
    }
    if let Some(k) = p.kind() {
        let _ = write!(s, " [{k}]");
    }
    for (set, choice) in p.variant_selections() {
        let _ = write!(s, " {{{set}={choice}}}");
    }
    let notes = [
        (p.is_instance(), "instance"),
        (p.is_abstract(), "class"),
        (!p.is_defined() && !p.is_abstract(), "over"),
        (!p.is_active(), "inactive"),
    ];
    for (_, n) in notes.iter().filter(|(on, _)| *on) {
        let _ = write!(s, " <{n}>");
    }
    s
}

pub fn tree(a: &Args) -> Output {
    fn walk(p: &Prim, indent: &str, properties: bool, out: &mut String) {
        let children = p.all_children();
        if properties {
            let bar = if children.is_empty() { "    " } else { "|   " };
            for x in p.authored_properties() {
                let _ = writeln!(out, "{indent}{bar}.{}", x.name());
            }
        }
        for (i, c) in children.iter().enumerate() {
            let last = i + 1 == children.len();
            let _ = writeln!(out, "{indent}{} {}", if last { "`--" } else { "|--" }, describe(c));
            walk(c, &format!("{indent}{}", if last { "    " } else { "|   " }), properties, out);
        }
    }
    let stage = Stage::open(a.file()?)?;
    report(&stage);
    let mut out = String::from("/\n");
    walk(&stage.root_prim(), "", a.properties, &mut out);
    Ok(out)
}

pub fn info(a: &Args) -> Output {
    let stage = Stage::open(a.file()?)?;
    let mut out = String::new();
    let mut line = |k: &str, v: String| {
        let _ = writeln!(out, "{k:<16}{v}");
    };
    let said = |f: &str| if stage.metadata(f).is_some() { "" } else { " (assumed)" };
    line("file", stage.root_layer().identifier.clone());
    line("default prim", stage.default_prim().map_or("-".into(), |p| p.path().to_string()));
    line("up axis", oxusd_geom::up_axis(&stage) + said("upAxis"));
    line("metres per unit", format!("{}{}", oxusd_geom::meters_per_unit(&stage), said("metersPerUnit")));
    if let (Some(s), Some(e)) = (stage.start_time(), stage.end_time()) {
        line("time range", format!("{s} to {e}, {} per second", stage.time_codes_per_second()));
    }
    let prims = stage.prims();
    let mut types: BTreeMap<&str, usize> = BTreeMap::new();
    let mut instances = 0;
    for p in &prims {
        *types.entry(p.type_name()).or_default() += 1;
        instances += p.is_instance() as usize;
    }
    line("prims", prims.len().to_string());
    line("instances", format!("{instances} of {} prototypes", stage.prototypes().len()));
    let g = Geometry::at(a.time());
    let b = g.world_bound(&stage.root_prim(), &["default", "render"]).aligned_range();
    line("bounds", range(&b));
    let _ = writeln!(out, "\nlayers");
    for l in stage.store().layers() {
        let _ = writeln!(out, "  {}", l.identifier);
    }
    let _ = writeln!(out, "\ntypes");
    let mut types: Vec<_> = types.into_iter().collect();
    types.sort_by_key(|(n, c)| (std::cmp::Reverse(*c), *n));
    for (n, c) in types {
        let _ = writeln!(out, "  {c:>7} {}", if n.is_empty() { "(no type)" } else { n });
    }
    let errors = stage.composition_errors();
    if !errors.is_empty() {
        let _ = writeln!(out, "\nproblems");
        errors.iter().for_each(|e| {
            let _ = writeln!(out, "  {e}");
        });
    }
    Ok(out)
}

fn range(r: &oxusd_gf::Range3d) -> String {
    if r.is_empty() {
        return "empty".into();
    }
    let p = |v: [f64; 3]| format!("({})", v.map(oxusd_gf::fmt_g6).join(", "));
    format!("{} to {}", p(r.min), p(r.max))
}

fn show(p: &Property, time: Time) -> String {
    if !p.is_attribute() {
        let t: Vec<String> = p.targets().iter().map(|t| format!("<{t}>")).collect();
        return format!("rel {} = [{}]", p.name(), t.join(", "));
    }
    let mut value = p.get(time).map_or("None".into(), |v| v.to_text());
    if let Some((i, _)) = value.char_indices().nth(2000) {
        value.truncate(i);
        value += " ...";
    }
    let samples = p.time_samples();
    let note = match (samples.first(), samples.last()) {
        (Some(a), Some(b)) => format!("  # {} samples, {a} to {b}", samples.len()),
        _ if !p.has_authored_value() => "  # fallback".into(),
        _ => String::new(),
    };
    format!("{} {} = {value}{note}", p.type_name(), p.name())
}

pub fn get(a: &Args) -> Output {
    let stage = Stage::open(a.file()?)?;
    let path = a.plain.get(1).ok_or("no path given")?;
    let at = Path::parse(path).filter(|p| p.is_absolute()).ok_or(format!("{path}: not a path"))?;
    let prim = stage.prim(&at.prim_path()).ok_or(format!("no prim at {}", at.prim_path()))?;
    if at.is_property() {
        let p = prim.property(at.name()).ok_or(format!("no property at {at}"))?;
        return Ok(show(&p, a.time()) + "\n");
    }
    let mut out = format!("{} {}\n", prim.path(), describe(&prim));
    if !prim.applied_schemas().is_empty() {
        let v: Vec<&str> = prim.applied_schemas().iter().map(Token::as_str).collect();
        let _ = writeln!(out, "schemas: {}", v.join(", "));
    }
    for p in prim.properties() {
        let _ = writeln!(out, "  {}", show(&p, a.time()));
    }
    Ok(out)
}

pub fn bounds(a: &Args) -> Output {
    let stage = Stage::open(a.file()?)?;
    let g = Geometry::at(a.time());
    let purposes = ["default", "render"];
    let prims = match a.plain.get(1) {
        Some(p) => {
            let at = Path::parse(p).ok_or(format!("{p}: not a path"))?;
            vec![stage.prim(&at).ok_or(format!("no prim at {p}"))?]
        }
        None => std::iter::once(stage.root_prim()).chain(stage.root_prim().children()).collect(),
    };
    let lines = prims.iter().map(|p| format!("{} {}\n", p.path(), range(&g.world_bound(p, &purposes).aligned_range())));
    Ok(lines.collect())
}

/// Composition errors, files that cannot be found and broken meshes.
fn problems(file: &str) -> Vec<String> {
    let stage = match Stage::open(file) {
        Ok(s) => s,
        Err(e) => return vec![e],
    };
    let mut v = stage.composition_errors();
    for p in stage.prims() {
        for x in p.authored_properties() {
            if !x.is_attribute() || !x.type_name().starts_with("asset") {
                continue;
            }
            let time = x.time_samples().first().map_or(Time::Default, |t| Time::At(*t));
            let assets = match x.get(time) {
                Some(Value::Asset(a)) => vec![a],
                Some(Value::AssetArray(a)) => a.to_vec(),
                _ => vec![],
            };
            // Tiled textures are named by pattern.
            let missing = assets.iter().filter(|a| !a.path.is_empty() && a.resolved.is_empty() && !a.path.contains("<UDIM>"));
            v.extend(missing.map(|a| format!("{}: cannot find @{}@", x.path(), a.path)));
        }
        if let Some(Err(e)) = Mesh::read(&p, Time::Default).map(|m| m.validate()) {
            v.push(format!("{}: {e}", p.path()));
        }
    }
    v
}

pub fn check(a: &Args) -> Output {
    a.file()?;
    let mut bad = 0;
    for f in &a.plain {
        let v = problems(f);
        println!("{f}: {}", if v.is_empty() { "ok".into() } else { format!("{} problems", v.len()) });
        v.iter().for_each(|e| println!("  {e}"));
        bad += !v.is_empty() as usize;
    }
    if bad > 0 { Err(format!("{bad} of {} files have problems", a.plain.len())) } else { Ok(String::new()) }
}

/// Bundle files into a `.usdz`, named relative to the first one's directory.
pub fn pack(a: &Args) -> Output {
    let [out, files @ ..] = a.plain.as_slice() else { return Err("no output given".into()) };
    let first = files.first().ok_or("no files to pack")?;
    if !out.ends_with(".usdz") {
        return Err(format!("{out}: name it .usdz"));
    }
    let first = absolute(first)?;
    let base = FilePath::new(&first).parent().ok_or("no directory")?;
    let mut entries = vec![];
    for f in files {
        let full = absolute(f)?;
        let name = FilePath::new(&full).strip_prefix(base).map_err(|_| format!("{f}: not under {}", base.display()))?;
        let name = name.to_string_lossy().replace('\\', "/");
        entries.push((name, std::fs::read(f).map_err(|e| format!("{f}: {e}"))?));
    }
    oxusd_sdf::read_layer(&entries[0].1).map_err(|e| format!("{}: must be a layer: {e}", entries[0].0))?;
    std::fs::write(out, oxusd_sdf::write_zip(&entries)?).map_err(|e| format!("{out}: {e}"))?;
    let stage = Stage::open(out)?;
    report(&stage);
    Ok(String::new())
}
