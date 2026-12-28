//! `oxusd bench`: time one operation, for `benchmarks/run.py`.

use oxusd_geom::Geometry;
use oxusd_sdf::{parse_usda, parse_usdc, write_usda, write_usdc};
use oxusd_stage::{Stage, Time};
use std::fs;
use std::hint::black_box;
use std::time::Instant;

/// A `/proc/self/status` entry in bytes, or zero where there is no such file.
fn memory(field: &str) -> u64 {
    let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = text.lines().find_map(|l| l.strip_prefix(field)?.strip_prefix(':'));
    line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
}

/// Run an operation several times. Prints the memory the first run added at
/// its peak, then the seconds each run took.
pub fn run(args: &[String]) -> Result<String, String> {
    let [op, file, scratch, count] = args else {
        return Err("bench takes <operation> <file> <scratch file> <count>".into());
    };
    let count: usize = count.parse().map_err(|_| "bad count")?;
    let read = || fs::read(file).map_err(|e| format!("{file}: {e}"));
    let text = |b: Vec<u8>| parse_usda(&b).map_err(|e| e.to_string());
    let binary = |b: Vec<u8>| parse_usdc(&b).map_err(|e| e.to_string());
    let save = |b: &[u8]| fs::write(scratch, b).map_err(|e| e.to_string());
    let stage = if matches!(op.as_str(), "flatten" | "bounds") { Some(Stage::open(file)?) } else { None };

    let mut out = String::new();
    // Forget the peak reached while getting ready. Only Linux can.
    let _ = fs::write("/proc/self/clear_refs", "5");
    let before = memory("VmRSS");
    for i in 0..count {
        let start = Instant::now();
        // Results are dropped after the clock stops.
        macro_rules! timed {
            ($e:expr) => {{
                let _result = black_box($e);
                start.elapsed().as_secs_f64()
            }};
        }
        let time = match (op.as_str(), &stage) {
            ("read-usda", _) => timed!(text(read()?)?),
            ("read-list", _) => timed!({
                let files = fs::read_to_string(file).map_err(|e| e.to_string())?;
                files.lines().map(|f| parse_usda(&fs::read(f).ok()?).ok()).collect::<Vec<_>>()
            }),
            ("read-usdc", _) => timed!(binary(read()?)?),
            ("usda-to-usdc", _) => timed!(save(&write_usdc(&text(read()?)?))?),
            ("usdc-to-usda", _) => timed!(save(write_usda(&binary(read()?)?).as_bytes())?),
            ("open-stage", _) => timed!(Stage::open(file)?),
            ("flatten", Some(s)) => timed!(s.flatten()),
            ("bounds", Some(s)) => timed!(Geometry::at(Time::Default).world_bound(&s.root_prim(), &["default"])),
            _ => return Err(format!("unknown operation {op}")),
        };
        if i == 0 {
            out += &format!("{}\n", memory("VmHWM").saturating_sub(before));
        }
        out += &format!("{time}\n");
    }
    Ok(out)
}
