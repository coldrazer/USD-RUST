mod compose;
mod parity;

use std::process::ExitCode;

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("parity") => return parity::run(&args[1..]),
        Some("compose") => compose_command(&args[1..]),
        _ => return ExitCode::from(2),
    };
    match r {
        Ok(s) => {
            print!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("oxusd: {e}");
            ExitCode::FAILURE
        }
    }
}
