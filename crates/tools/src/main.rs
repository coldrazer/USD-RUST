mod parity;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("parity") => parity::run(&args[1..]),
        _ => std::process::ExitCode::from(2),
    }
}
