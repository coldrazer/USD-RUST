//! `oxusd parity <mode> <file list> <output dir>`: run one operation on every
//! listed file and write each result to `<index>.txt`, for comparison with
//! the same operation in the reference implementation.

use oxusd_pcp::{Cache, Payloads};
use oxusd_sdf::Value;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

pub fn run(args: &[String]) -> ExitCode {
    let [mode, list, out] = args else {
        eprintln!("usage: oxusd parity <mode> <file list> <output dir>");
        return ExitCode::from(2);
    };
    let files = std::fs::read_to_string(list).expect("file list");
    std::fs::create_dir_all(out).expect("output dir");
    let files: Vec<&str> = files.lines().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            let work = || loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(f) = files.get(i) else { return };
                if let "to-usdc" | "to-usdz" = mode.as_str() {
                    // Leave files for the reference to read back.
                    let d = std::fs::read(f).ok().and_then(|b| oxusd_sdf::parse_usda(&b).ok());
                    if let Some(d) = d {
                        let mut bytes = oxusd_sdf::write_usdc(&d);
                        if mode == "to-usdz" {
                            bytes = oxusd_sdf::write_zip(&[("root.usdc".into(), bytes)]).expect("package");
                        }
                        let path = Path::new(out).join(format!("{i}.{}", &mode[3..]));
                        std::fs::write(path, bytes).expect("write result");
                    }
                    continue;
                }
                let r = std::panic::catch_unwind(|| one(mode, f));
                let text = match r {
                    Ok(Ok(t)) => t,
                    Ok(Err(e)) => format!("ERROR {e}\n"),
                    Err(_) => "PANIC\n".to_string(),
                };
                std::fs::write(Path::new(out).join(format!("{i}.txt")), text).expect("write result");
            };
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, work).expect("thread");
        }
    });
    ExitCode::SUCCESS
}

fn one(mode: &str, file: &str) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    match mode {
        "usda" => {
            let d = oxusd_sdf::parse_usda(&bytes).map_err(|e| e.to_string())?;
            Ok(oxusd_sdf::write_usda(&d))
        }
        // Read a layer in either format.
        "layer" => {
            let d = if file.ends_with(".usdz") {
                let store = oxusd_sdf::LayerStore::default();
                (*store.open(file)?.data()).clone()
            } else if bytes.starts_with(b"PXR-USDC") {
                oxusd_sdf::parse_usdc(&bytes).map_err(|e| e.to_string())?
            } else {
                oxusd_sdf::parse_usda(&bytes).map_err(|e| e.to_string())?
            };
            Ok(oxusd_sdf::write_usda(&d))
        }
        // Text to binary and back to text.
        "roundtrip" => {
            let d = oxusd_sdf::parse_usda(&bytes).map_err(|e| e.to_string())?;
            let d = oxusd_sdf::parse_usdc(&oxusd_sdf::write_usdc(&d)).map_err(|e| e.to_string())?;
            Ok(oxusd_sdf::write_usda(&d))
        }
        "pcp" => pcp(file),
        "stage" => stage(file),
        "geom" => geom(file),
        "flatten" => Ok(oxusd_sdf::write_usda(&oxusd_stage::Stage::open(file)?.flatten().data())),
        _ => Err(format!("unknown mode {mode}")),
    }
}

fn num(x: f64) -> String {
    // Nine significant digits, as `%.9g` gives.
    if x == 0.0 {
        return "0".into();
    }
    let e = x.abs().log10().floor() as i32;
    let s = format!("{:.*}", (8 - e).clamp(0, 17) as usize, x);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

/// Composition of every prim: contributing nodes, children, properties.
fn pcp(file: &str) -> Result<String, String> {
    use oxusd_sdf::Path as P;
    let store = Arc::new(oxusd_sdf::LayerStore::default());
    let root = store.open(file)?;
    let base = format!("{}/", Path::new(file).parent().unwrap().display());
    let short = |l: &oxusd_sdf::Layer| {
        l.identifier.replace(&base, "").split(":SDF_FORMAT_ARGS:").next().unwrap().to_string()
    };
    let fallbacks = [("standin".to_string(), vec!["render".to_string()])].into();
    let cache = Cache::with_options(store, &root, None, Payloads::All, fallbacks, Default::default());
    let mut out = vec!["layers ".to_string()
        + &cache
            .layer_stack()
            .layers
            .iter()
            .map(|l| format!("{}({},{})", short(&l.layer), num(l.offset.offset), num(l.offset.scale)))
            .collect::<Vec<_>>()
            .join(" ")];
    let mut open = vec![P::root()];
    let mut count = 0;
    while let Some(p) = open.pop().filter(|_| count < 20000) {
        count += 1;
        let index = cache.prim_index(&p);
        let mut t = p.to_string() + if index.is_instanceable() { " instance" } else { "" };
        for n in index.nodes().iter().filter(|n| n.has_specs && n.can_contribute()) {
            let layers: Vec<String> =
                n.stack().layers.iter().filter(|l| l.data.has_spec(n.path())).map(|l| short(&l.layer)).collect();
            let map: Vec<String> =
                n.map_to_root.source_to_target().iter().map(|(a, b)| format!("{a}->{b}")).collect();
            t += &format!("\n  {} {}<{}> {}", n.arc.name(), layers.join(","), n.path(), map.join(" "));
            let o = n.map_to_root.offset;
            if !o.is_identity() {
                t += &format!(" offset={} scale={}", num(o.offset), num(o.scale));
            }
        }
        let (names, banned) = index.child_names();
        t += &format!("\n  children {}", names.join(" "));
        if !banned.is_empty() {
            t += &format!("\n  prohibited {}", banned.iter().cloned().collect::<Vec<_>>().join(" "));
        }
        t += &format!("\n  properties {}", index.property_names().join(" "));
        out.push(t);
        open.extend(names.iter().rev().map(|n| p.child(n.clone())));
    }
    Ok(out.join("\n\n") + "\n")
}

/// What a stage reports for every prim and property, recorded as a layer.
fn stage(file: &str) -> Result<String, String> {
    use oxusd_sdf::keys::*;
    use oxusd_sdf::schema::{find_type, is_structural, metadata_type};
    use oxusd_sdf::{Dict, LayerData, ListOp, Path as P, SpecType, TimeSamples, Token, Value};
    use oxusd_stage::Time;
    let s = oxusd_stage::Stage::open(file)?;
    let layer = oxusd_sdf::Layer::anonymous("stage.usda");
    let skip = [TYPE_NAME, CUSTOM, VARIABILITY, DEFAULT, TIME_SAMPLES, SPLINE, SPECIFIER];
    // Tokens in dictionaries pass through Python as strings.
    fn strings(v: Value) -> Value {
        match v {
            Value::Token(t) => Value::String(t.to_string()),
            Value::Dictionary(d) => Value::Dictionary(d.into_iter().map(|(k, v)| (k, strings(v))).collect()),
            v => v,
        }
    }
    let put = |out: &mut LayerData, ty: SpecType, p: &P, m: Vec<(Token, Value)>| {
        for (k, v) in m {
            let v = if v.as_dict().is_some() { strings(v) } else { v };
            if !skip.contains(&k.as_str()) && (metadata_type(ty, &k).is_some() || is_structural(ty, &k)) {
                out.set(p, k, v);
            }
        }
    };
    let text = |a: &oxusd_sdf::AssetPath| format!("{}|{}", a.path, a.resolved);
    let shown = |v: Value| match &v {
        Value::Asset(a) => Value::String(text(a)),
        Value::AssetArray(a) => Value::String(a.iter().map(text).collect::<Vec<_>>().join(" ")),
        _ => v,
    };
    layer.edit(|out| {
        let root = s.root_prim();
        put(out, SpecType::PseudoRoot, &P::root(), root.all_metadata());
        let mut open = root.all_children();
        open.reverse();
        let mut count = 0;
        while let Some(prim) = open.pop().filter(|_| count < 400) {
            count += 1;
            let p = prim.path();
            out.create_prim(p);
            out.set(p, SPECIFIER, Value::Specifier(prim.specifier()));
            if !prim.type_name().is_empty() {
                out.set(p, TYPE_NAME, Value::Token(prim.type_name().clone()));
            }
            put(out, SpecType::Prim, p, prim.all_metadata());
            let flags = [
                ("active", prim.is_active()),
                ("loaded", prim.is_loaded()),
                ("model", prim.is_model()),
                ("group", prim.is_group()),
                ("component", prim.is_component()),
                ("defined", prim.is_defined()),
                ("abstract", prim.is_abstract()),
                ("instance", prim.is_instance()),
                ("proxy", prim.is_instance_proxy()),
                ("payload", prim.has_payload()),
            ];
            let flags: Vec<&str> = flags.iter().filter(|(_, f)| *f).map(|(n, _)| *n).collect();
            let mut note = Dict::new();
            note.insert("flags".into(), flags.join(" ").as_str().into());
            note.insert("schemas".into(), prim.applied_schemas().join(" ").as_str().into());
            out.set(p, "customData", Value::Dictionary(note));
            for prop in prim.properties() {
                let q = p.property(prop.name().clone());
                let targets = prop.targets();
                if !prop.is_attribute() {
                    out.create_relationship(&q, prop.is_custom());
                    if !targets.is_empty() {
                        out.set(&q, TARGET_PATHS, Value::PathListOp(ListOp::explicit(targets)));
                    }
                    put(out, SpecType::Relationship, &q, prop.all_metadata());
                    continue;
                }
                let ty = prop.type_name();
                if find_type(&ty).is_none() {
                    continue;
                }
                let ty = if ty.starts_with("asset") { "string" } else { &ty };
                out.create_attribute(&q, ty, prop.variability(), prop.is_custom());
                put(out, SpecType::Attribute, &q, prop.all_metadata());
                if !targets.is_empty() {
                    out.set(&q, CONNECTION_PATHS, Value::PathListOp(ListOp::explicit(targets)));
                }
                let authored = prop.has_authored_value();
                let times = prop.time_samples();
                let mut note = Dict::new();
                note.insert("authored".into(), Value::Bool(authored));
                note.insert("samples".into(), Value::Int(times.len() as i32));
                out.set(&q, "customData", Value::Dictionary(note));
                if let Some(v) = prop.get(Time::Default) {
                    out.set(&q, DEFAULT, shown(v));
                }
                if authored {
                    let mut t = if times.is_empty() {
                        if prop.might_be_time_varying() { vec![0.0, 1.5, 10.0, 24.25] } else { vec![1.0] }
                    } else {
                        let n = times.len();
                        let mut t = vec![times[0] - 1.0, times[0], times[n / 2], times[n - 1], times[n - 1] + 1.0];
                        t.extend(times.get(1).map(|x| (times[0] + x) / 2.0));
                        t
                    };
                    t.sort_by(f64::total_cmp);
                    t.dedup();
                    let mut m = TimeSamples::default();
                    for t in t {
                        m.insert(t, prop.get(t).map_or(Value::Block, shown));
                    }
                    out.set(&q, TIME_SAMPLES, Value::TimeSamples(Arc::new(m)));
                }
            }
            open.extend(prim.all_children().into_iter().rev());
        }
    });
    Ok(oxusd_sdf::write_usda(&layer.data()))
}

/// Six significant digits, as `%.6g` gives, with noise near zero dropped.
fn six(x: f64) -> String {
    if x.abs() < 1e-7 { "0".into() } else { oxusd_gf::fmt_g6(x) }
}

/// A value's length and numbers added up, to compare without printing it.
fn digest(ty: &str, v: Option<Value>) -> String {
    let ty = ty.trim_end_matches("[]");
    let single = ty.ends_with('f') || ty.starts_with("float");
    let Some(v) = v else { return "none".into() };
    let n = if v.is_array() { v.len().unwrap_or(0) } else { 1 };
    let mut total = 0.0f64;
    for i in 0..n {
        let e = if v.is_array() { v.element(i) } else { Some(v.clone()) };
        let numbers: Vec<f64> = match e {
            Some(Value::Asset(_)) | None => vec![0.0],
            Some(e) => match (e.as_str(), e.as_bool()) {
                (Some(s), _) => vec![s.chars().count() as f64],
                (_, Some(b)) => vec![b as u8 as f64],
                _ => {
                    let text = e.to_text();
                    text.split(['(', ')', ',', ' ']).filter_map(|x| x.parse::<f64>().ok()).map(|x| if single { x as f32 as f64 } else { x }).collect()
                }
            },
        };
        total += numbers.iter().enumerate().map(|(j, x)| x * (1 + i % 7 + j) as f64).sum::<f64>();
    }
    let total = if total.abs() > 1e-5 { total } else { 0.0 };
    let sci = format!("{total:.4e}");
    format!("{n} {}", oxusd_gf::fmt_g6(sci.parse().unwrap_or(total)))
}

/// Transforms, visibility, purpose, bounds and primvars of every prim.
fn geom(file: &str) -> Result<String, String> {
    use oxusd_stage::Time;
    let s = oxusd_stage::Stage::open(file)?;
    let start = match (s.start_time(), s.end_time()) {
        (None, _) | (_, None) => 1.0,
        (Some(t), _) => t,
    };
    let mut out = String::new();
    for time in [Time::Default, Time::At(start + 0.5)] {
        out += &match time {
            Time::Default => "time default\n".to_string(),
            Time::At(t) => format!("time {}\n", six(t)),
        };
        let g = oxusd_geom::Geometry::at(time);
        let mut open = vec![s.root_prim()];
        let mut count = 0;
        while let Some(prim) = open.pop().filter(|_| count <= 400) {
            count += 1;
            let m = g.world_transform(&prim);
            let cells: Vec<String> = m.0.iter().flat_map(|r| r[..3].iter().map(|x| six(*x))).collect();
            out += &format!("{} [{}]", prim.path(), cells.join(" "));
            if prim.is_a("Imageable") {
                let seen = if g.is_visible(&prim) { "inherited" } else { "invisible" };
                out += &format!(" {} {seen}", g.purpose(&prim));
            }
            if prim.is_active() && prim.is_defined() && !prim.is_abstract() {
                let b = g.world_bound(&prim, &["default", "render", "proxy", "guide"]).aligned_range();
                if b.is_empty() {
                    out += " empty";
                } else {
                    let v: Vec<String> = b.min.iter().chain(&b.max).map(|x| six(*x)).collect();
                    out += &format!(" ({})", v.join(" "));
                }
            }
            out.push('\n');
            for v in oxusd_geom::primvars(&prim, time) {
                let value = digest(&v.type_name, v.flattened());
                let (name, ty, how) = (&v.name, &v.type_name, &v.interpolation);
                out += &format!("  {name} {ty} {how} {} <{}> {value}\n", v.element_size, v.prim);
            }
            open.extend(prim.all_children().into_iter().rev());
        }
    }
    Ok(out)
}
