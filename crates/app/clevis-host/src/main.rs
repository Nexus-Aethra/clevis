mod adapter;
mod apply;
mod autostart_store;
mod commands;
mod config;
mod control;
mod rpc_util;
mod system;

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
        println!("  clevis-host serve [--config FILE] [--plugin-dir DIR] [--data-dir DIR] [--autostart-dir DIR] [--control-socket PATH]");
        println!("  clevis-host headless [--config-root DIR | --config FILE] [--plugin-dir DIR] [--control-socket PATH]");
        println!("  clevis-host serve --headless [--config-root DIR | --config FILE] [--plugin-dir DIR] [--control-socket PATH]");
        println!("  clevis-host state-demo [--config FILE] [--plugin-dir DIR] [--data-dir DIR] [--a-v2 LIB_A_V2]");
        println!("  clevis-host demo --a LIB_A --b LIB_B [--a-manifest FILE] [--b-manifest FILE]");
        println!("  clevis-host reload-demo --a-v1 LIB_A --a-v2 LIB_A_V2 --b LIB_B");
        println!("  clevis-host retire-demo --a-v1 LIB_A --a-v2 LIB_A_V2 --b LIB_B");
        println!("  clevis-host bench --a LIB_A --b LIB_B");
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
        "demo" => commands::demo(&args[1..]),
        "reload-demo" => commands::reload_demo(&args[1..]),
        "retire-demo" => commands::retire_demo(&args[1..]),
        "state-demo" => commands::state_demo(&args[1..]),
        "bench" => commands::bench(&args[1..]),
        "serve" => commands::serve(&args[1..]),
        #[cfg(unix)]
        "headless" => commands::headless_serve(&args[1..]),
        #[cfg(not(unix))]
        "headless" => Err(
            "the headless v-kernel control plane (Unix domain socket + worker bridge) is only supported on Unix-like systems"
                .into(),
        ),
        other => Err(format!("unknown command: {other}")),
    }
}
