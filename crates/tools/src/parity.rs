//! `oxusd parity <mode> <file list> <output dir>`: run one operation on every
//! listed file and write each result to `<index>.txt`, for comparison with
//! the same operation in the reference implementation.

use std::path::Path;
use std::process::ExitCode;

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
        _ => Err(format!("unknown mode {mode}")),
    }
}
