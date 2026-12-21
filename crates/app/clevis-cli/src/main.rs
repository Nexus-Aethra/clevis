use clevis_codegen::generate_rust;
use clevis_manifest::Manifest;
use clevis_rpc::{decode_response, encode_request, RpcRequest, RPC_VERSION};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod tui;

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        println!("usage:");
        println!("  clevis rpc generate <plugin-dir>");
        println!("  clevis rpc check <plugin-dir>");
        println!("  clevis grant <plugin-id> <service> [--socket PATH]");
        println!("  clevis revoke <plugin-id> <service> [--socket PATH]");
        println!(
            "  clevis plugin reload <plugin-id> --library PATH --manifest FILE [--socket PATH]"
        );
        println!("  clevis plugin status [--socket PATH]");
        println!("  clevis snapshot [--socket PATH]");
        println!("  clevis apply -f FILE [--socket PATH]");
        println!("  clevis tui [attach] [--socket PATH]");
        return Ok(());
    }

    match args[0].as_str() {
        "rpc" => rpc(&args[1..]),
        "grant" => permission_command(&args[1..], "/system/cli/grant", "grant"),
        "revoke" => permission_command(&args[1..], "/system/cli/revoke", "revoke"),
        "plugin" => plugin(&args[1..]),
        "snapshot" => snapshot(&args[1..]),
        "apply" => apply(&args[1..]),
        "tui" => tui(&args[1..]),
        other => Err(format!("unknown command: {other}")),
    }
}

fn rpc(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("rpc requires generate|check and <plugin-dir>".into());
    }
    let dir = PathBuf::from(&args[1]);
    match args[0].as_str() {
        "generate" => generate(&dir),
        "check" => check(&dir),
        other => Err(format!("unknown rpc command: {other}")),
    }
}

fn generate(dir: &Path) -> Result<(), String> {
    let manifest = Manifest::load_dir(dir).map_err(|e| e.to_string())?;
    let code = generate_rust(&manifest);
    let output = dir.join("src/generated/rpc/mod.rs");
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&output, code).map_err(|e| e.to_string())?;
    println!("generated {}", output.display());
    Ok(())
}

fn check(dir: &Path) -> Result<(), String> {
    let manifest = Manifest::load_dir(dir).map_err(|e| e.to_string())?;
    let expected = generate_rust(&manifest);
    let output = dir.join("src/generated/rpc/mod.rs");
    let actual = std::fs::read_to_string(&output).map_err(|e| e.to_string())?;
    if actual != expected {
        return Err(format!(
            "{} is stale; run clevis rpc generate",
            output.display()
        ));
    }
    println!("checked {}", output.display());
    Ok(())
}

fn permission_command(args: &[String], service: &str, method: &str) -> Result<(), String> {
    if args.len() < 2 {
        return Err(format!("{method} requires <plugin-id> and <service>"));
    }
    let plugin_id = args[0].clone();
    let target_service = args[1].clone();
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--permissions" | "--control-plugin" | "--control-manifest" => {
                return Err(format!(
                    "{} is no longer supported; start clevis-host serve and use --socket",
                    args[index]
                ));
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let payload = serde_json::to_vec(&serde_json::json!({
        "plugin_id": plugin_id,
        "service": target_service,
    }))
    .unwrap();
    let response = control_request(&socket, service, method, payload)?;
    print_response(response)
}

fn plugin(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("plugin requires reload|status".into());
    }
    match args[0].as_str() {
        "reload" => plugin_reload(&args[1..]),
        "status" => plugin_status(&args[1..]),
        other => Err(format!("unknown plugin command: {other}")),
    }
}

fn plugin_reload(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("plugin reload requires <plugin-id>".into());
    }
    let plugin_id = args[0].clone();
    let mut library = None;
    let mut manifest = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--library" => {
                index += 1;
                library = Some(PathBuf::from(
                    args.get(index).ok_or("--library requires a path")?,
                ));
            }
            "--manifest" => {
                index += 1;
                manifest = Some(PathBuf::from(
                    args.get(index).ok_or("--manifest requires a path")?,
                ));
            }
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let library = library.ok_or("plugin reload requires --library")?;
    let manifest = manifest.ok_or("plugin reload requires --manifest")?;
    let payload = serde_json::to_vec(&serde_json::json!({
        "plugin_id": plugin_id,
        "library_path": library.to_string_lossy(),
        "manifest_path": manifest.to_string_lossy(),
    }))
    .unwrap();
    let response = control_request(&socket, "/system/cli/reload", "reload", payload)?;
    print_response(response)
}

fn plugin_status(args: &[String]) -> Result<(), String> {
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let response = control_request(&socket, "/system/cli/status", "status", Vec::new())?;
    print_response(response)
}

fn snapshot(args: &[String]) -> Result<(), String> {
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let response = control_request(&socket, "/system/cli/snapshot", "snapshot", Vec::new())?;
    print_response(response)
}

fn apply(args: &[String]) -> Result<(), String> {
    let mut file: Option<PathBuf> = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-f" | "--file" => {
                index += 1;
                file = Some(PathBuf::from(
                    args.get(index).ok_or("-f/--file requires a path")?,
                ));
            }
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let file = file.ok_or("apply requires -f FILE")?;
    let yaml = std::fs::read(&file).map_err(|error| format!("read {}: {error}", file.display()))?;
    let response = control_request(&socket, "/system/host/apply", "apply", yaml)?;
    print_response(response)
}

fn tui(args: &[String]) -> Result<(), String> {
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 0;
    if args.first().map(String::as_str) == Some("attach") {
        index = 1;
    }
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    tui::run(&socket)
}

fn control_request(
    socket: &Path,
    service: &str,
    method: &str,
    payload: Vec<u8>,
) -> Result<clevis_rpc::RpcResponse, String> {
    let request = RpcRequest {
        version: RPC_VERSION,
        id: 1,
        service: service.into(),
        method: method.into(),
        payload,
    };
    let request_bytes = encode_request(&request).map_err(|e| e.to_string())?;
    let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&(request_bytes.len() as u64).to_be_bytes())
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&request_bytes)
        .map_err(|e| e.to_string())?;
    let mut len_bytes = [0u8; 8];
    stream
        .read_exact(&mut len_bytes)
        .map_err(|e| e.to_string())?;
    let len = u64::from_be_bytes(len_bytes) as usize;
    let mut response_bytes = vec![0u8; len];
    stream
        .read_exact(&mut response_bytes)
        .map_err(|e| e.to_string())?;
    let response = decode_response(&response_bytes).map_err(|e| e.to_string())?;
    if response.id != request.id {
        return Err(format!(
            "response id mismatch: expected {}, got {}",
            request.id, response.id
        ));
    }
    Ok(response)
}

fn print_response(response: clevis_rpc::RpcResponse) -> Result<(), String> {
    if !response.ok {
        return Err(response
            .error
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|| "command failed".into()));
    }
    println!("{}", String::from_utf8_lossy(&response.payload));
    Ok(())
}
