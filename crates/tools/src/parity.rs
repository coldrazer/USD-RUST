//! `oxusd parity <mode> <file list> <output dir>`: run one operation on every
//! listed file and write each result to `<index>.txt`, for comparison with
//! the same operation in the reference implementation.

use oxusd_pcp::{Cache, Payloads};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

pub fn run(args: &[String]) -> ExitCode {
    let [mode, list, out] = args else {
        eprintln!("usage: oxusd parity <usda> <file list> <output dir>");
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
                if mode == "to-usdc" {
                    // Leave binary files for the reference to read back.
                    let d = std::fs::read(f).ok().and_then(|b| oxusd_sdf::parse_usda(&b).ok());
                    if let Some(d) = d {
                        let path = Path::new(out).join(format!("{i}.usdc"));
                        std::fs::write(path, oxusd_sdf::write_usdc(&d)).expect("write result");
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
