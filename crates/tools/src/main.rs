//! `oxusd`: inspect, convert and check USD files from the command line.

mod bench;
mod commands;
mod compose;
mod parity;

use std::io::Write;
use std::process::ExitCode;

const USAGE: &str = "\
oxusd: read, inspect and convert USD files

  oxusd cat <file> [-o <out>]          print a layer as text, or convert it
                                       to .usda, or to binary .usdc or .usd
  oxusd flatten <file> [-o <out>]      compose a stage into a single layer
  oxusd tree <file> [-p]               show the prims [and their properties]
  oxusd info <file>                    summarize a stage
  oxusd get <file> <path> [-t <time>]  show a prim or property
  oxusd bounds <file> [<path>] [-t <time>]
                                       world-space bounding boxes
  oxusd check <file>...                find missing files, composition errors
                                       and broken meshes
  oxusd pack <out.usdz> <file>...      bundle files; the first is the root
  oxusd compose <file> [--session <file>] [--fallback <set>=<selection>]
                                       show where every opinion comes from
  oxusd parity <mode> <list> <out>     record results for scripts/check.sh
";

fn compose_command(args: &[String]) -> Result<String, String> {
    let mut o = compose::Options::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--session" => o.session = Some(value()?),
            "--payloads" => o.payloads = Some((true, value()?)),
            "--no-payloads" => o.payloads = Some((false, value()?)),
            "--fallback" => {
                let v = value()?;
                let (set, sel) = v.split_once('=').ok_or("--fallback takes <set>=<selection>")?;
                o.fallbacks.entry(set.into()).or_default().push(sel.into());
            }
            f => o.file = f.into(),
        }
    }
    compose::run(o)
}

fn main() -> ExitCode {
    // Scenes nest deeper than the default stack allows on some systems.
    let work = std::thread::Builder::new().stack_size(256 << 20).spawn(command);
    work.expect("thread").join().unwrap_or(ExitCode::FAILURE)
}

fn command() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((name, rest)) = args.split_first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let run = |f: fn(&commands::Args) -> commands::Output| commands::Args::parse(rest).and_then(|a| f(&a));
    let r = match name.as_str() {
        "cat" => run(commands::cat),
        "flatten" => run(commands::flatten),
        "tree" => run(commands::tree),
        "info" => run(commands::info),
        "get" => run(commands::get),
        "bounds" => run(commands::bounds),
        "check" => run(commands::check),
        "pack" => run(commands::pack),
        "compose" => compose_command(rest),
        "bench" => bench::run(rest),
        "parity" => return parity::run(rest),
        "help" | "-h" | "--help" => Ok(USAGE.into()),
        _ => {
            eprint!("oxusd: unknown command {name}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(s) => {
            // The reader may stop early, as `head` does.
            let _ = std::io::stdout().write_all(s.as_bytes());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("oxusd: {e}");
            ExitCode::FAILURE
        }
    }
}
