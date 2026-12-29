mod commands;

fn main() {
    let _ = clevis_platform::console::enable_utf8_console();
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        println!("usage:");
        println!("  clevis-host serve [--config-root DIR | --config FILE] [--plugin-dir DIR] [--data-dir DIR] [--control-socket PATH] [--default-plugins A,B]");
        println!("  clevis-host plugin-process <plugin-library> [args...]");
        return Ok(());
    }
    if args[0] == "plugin-process" {
        return match commands::plugin_process(&args[1..]) {
            Ok(0) => Ok(()),
            Ok(code) => std::process::exit(code),
            Err(error) => Err(error),
        };
    }
    match args[0].as_str() {
        "serve" => commands::serve(&args[1..]),
        other => Err(format!("unknown command: {other}")),
    }
}
