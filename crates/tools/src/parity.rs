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
        _ => Err(format!("unknown mode {mode}")),
    }
}
