use clevis_build::{build_plugin, list_backends, BuildRequest};
use clevis_codegen::{
    generate_rust, generate_sdk, verify_sdk_dir, write_sdk, IdlIr, SUPPORTED_LANGUAGES,
    SUPPORTED_MODES, SUPPORTED_TRANSPORTS,
};
use clevis_manifest::Manifest;
use clevis_rpc::{
    decode_response, encode_control, encode_request, ControlEnvelope, RpcRequest, RpcResponse,
    CONTROL_PROTOCOL_VERSION, RPC_VERSION,
};
use clevis_trust::{hex_encode, PublicKey, SecretKey};
use serde_json::json;
use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

mod tui;

static TOKEN_OVERRIDE: OnceLock<String> = OnceLock::new();
const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = extract_global_token(raw_args)?;
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return Ok(());
    }

    match args[0].as_str() {
        "rpc" => rpc(&args[1..]),
        "idl" => idl(&args[1..]),
        "sdk" => sdk(&args[1..]),
        "grant" => permission_command(&args[1..], "grant"),
        "revoke" => permission_command(&args[1..], "revoke"),
        "scope" => scope_command(&args[1..]),
        "plugin" => plugin(&args[1..]),
        "snapshot" => snapshot(&args[1..]),
        "apply" => apply(&args[1..]),
        "audit" => audit(&args[1..]),
        "config" => config(&args[1..]),
        "call" => call(&args[1..]),
        "migrate" => migrate(&args[1..]),
        "build" => build_cmd(&args[1..]),
        "install" => install_cmd(&args[1..], false),
        "update" => install_cmd(&args[1..], true),
        "backend" => backend(&args[1..]),
        "trust" => trust(&args[1..]),
        "tui" => tui_command(&args[1..]),
        other => Err(format!("unknown command: {other}")),
    }
}

fn print_help() {
    println!("usage:");
    println!("  clevis rpc generate <plugin-dir> | check <plugin-dir>");
    println!("  clevis idl export <plugin-dir> [--out FILE]");
    println!("  clevis sdk list | generate <plugin-dir> --lang L --out DIR [--mode M] [--package P] [--transport T]");
    println!("  clevis sdk check <plugin-dir> --lang L --out DIR [--mode M]; sdk pack <plugin-dir> --lang L --out DIR");
    println!("  clevis grant/revoke <plugin-id> <service|aggregate-path> [--socket PATH]");
    println!("  clevis scope list | get <path> | set <path> [--default-grant PATH]... | remove <path> [--socket PATH]");
    println!("  clevis plugin admit <plugin-id> --mount /system/<path> [--library PATH] [--manifest FILE] [--socket PATH]");
    println!("  clevis plugin reload <plugin-id|--all> [--library PATH] [--manifest FILE] [--socket PATH]");
    println!(
        "  clevis plugin rollback|enable|unload|disable <plugin-id> [--force] [--socket PATH]"
    );
    println!("  clevis plugin status [--socket PATH]");
    println!("  clevis snapshot [list|show|diff|replay|restore] [options] [--socket PATH]");
    println!("  clevis apply -f FILE [--dry-run] [--prune] [--namespace NS] [--socket PATH]");
    println!("  clevis audit [--limit N] [--plugin-id ID] [--action NAME] [--socket PATH]");
    println!("  clevis config get <plugin-id> | set <plugin-id> --file FILE [--no-reload] | reload [--socket PATH]");
    println!(
        "  clevis call <service> <method> [--payload TEXT|--hex HEX] [--as CALLER] [--socket PATH]"
    );
    println!("  clevis migrate status [--socket PATH]");
    println!("  clevis build <source> [--out DIR] [--backend cargo|npm|git|local] [--rev REV]");
    println!("  clevis install|update <package-dir> [--socket PATH]");
    println!("  clevis backend list | info <name>");
    println!("  clevis trust keygen --out FILE | sign <lib> --key FILE | verify <plugin-id> | verify-file <lib> --pubkey FILE");
    println!("  clevis tui [attach] [--socket PATH]");
    println!(
        "global: --token TOKEN | --token-file FILE (or CLEVIS_CONTROL_TOKEN, or <socket>.token)"
    );
}

fn extract_global_token(mut args: Vec<String>) -> Result<Vec<String>, String> {
    let mut output = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--token" => {
                index += 1;
                let token = args.get(index).ok_or("--token requires a value")?.clone();
                let _ = TOKEN_OVERRIDE.set(token);
            }
            "--token-file" => {
                index += 1;
                let path = args.get(index).ok_or("--token-file requires a path")?;
                let token = std::fs::read_to_string(path)
                    .map_err(|e| format!("read token file {path}: {e}"))?
                    .trim()
                    .to_string();
                let _ = TOKEN_OVERRIDE.set(token);
            }
            _ => output.push(args[index].clone()),
        }
        index += 1;
    }
    args.clear();
    Ok(output)
}

fn resolve_token(socket: &Path) -> String {
    if let Some(token) = TOKEN_OVERRIDE.get() {
        return token.clone();
    }
    if let Ok(token) = env::var("CLEVIS_CONTROL_TOKEN") {
        if !token.trim().is_empty() {
            return token.trim().to_string();
        }
    }
    let mut token_file = socket.as_os_str().to_os_string();
    token_file.push(".token");
    if let Ok(token) = std::fs::read_to_string(PathBuf::from(token_file)) {
        return token.trim().to_string();
    }
    String::new()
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

fn idl(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args[0] != "export" {
        return Err("idl requires export <plugin-dir> [--out FILE]".into());
    }
    let mut dir: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--out" => {
                index += 1;
                out = Some(PathBuf::from(
                    args.get(index).ok_or("--out requires a path")?,
                ));
            }
            other if dir.is_none() && !other.starts_with("--") => dir = Some(PathBuf::from(other)),
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let dir = dir.ok_or("idl export requires <plugin-dir>")?;
    let manifest = Manifest::load_dir(&dir).map_err(|e| e.to_string())?;
    let ir = IdlIr::from_manifest(&manifest);
    let json = ir.to_json();
    if let Some(out) = out {
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        std::fs::write(&out, &json).map_err(|e| format!("write {}: {e}", out.display()))?;
        println!("wrote {}", out.display());
    } else {
        println!("{json}");
    }
    Ok(())
}

fn sdk(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("sdk requires list|generate|check|pack".into());
    }
    if args[0] == "list" {
        println!(
            "{}",
            json!({
                "languages": SUPPORTED_LANGUAGES,
                "modes": SUPPORTED_MODES,
                "transports": SUPPORTED_TRANSPORTS,
                "generator_version": clevis_codegen::GENERATOR_VERSION
            })
        );
        return Ok(());
    }
    let command = args[0].clone();
    if !matches!(command.as_str(), "generate" | "check" | "pack") {
        return Err(format!("unknown sdk command: {command}"));
    }
    let mut dir: Option<PathBuf> = None;
    let mut language: Option<String> = None;
    let mut mode = "both".to_string();
    let mut out: Option<PathBuf> = None;
    let mut package: Option<String> = None;
    let mut transport = "in-process".to_string();
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--lang" => {
                index += 1;
                language = Some(args.get(index).ok_or("--lang requires a value")?.clone());
            }
            "--mode" => {
                index += 1;
                mode = args.get(index).ok_or("--mode requires a value")?.clone();
            }
            "--out" => {
                index += 1;
                out = Some(PathBuf::from(
                    args.get(index).ok_or("--out requires a path")?,
                ));
            }
            "--package" => {
                index += 1;
                package = Some(args.get(index).ok_or("--package requires a value")?.clone());
            }
            "--transport" => {
                index += 1;
                transport = args
                    .get(index)
                    .ok_or("--transport requires a value")?
                    .clone();
            }
            other if dir.is_none() && !other.starts_with("--") => dir = Some(PathBuf::from(other)),
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let dir = dir.ok_or("sdk requires <plugin-dir>")?;
    let language = language.ok_or("sdk requires --lang")?;
    let manifest = Manifest::load_dir(&dir).map_err(|e| e.to_string())?;
    let generated = generate_sdk(&manifest, &language, &mode, package.as_deref(), &transport)?;
    let out = out.unwrap_or_else(|| PathBuf::from(format!("sdk-{language}")));
    match command.as_str() {
        "generate" | "pack" => {
            write_sdk(&out, &generated)?;
            println!(
                "{}",
                json!({
                    "out": out.to_string_lossy(),
                    "packed": command == "pack",
                    "plugin_id": generated.manifest.plugin_id,
                    "language": generated.manifest.language,
                    "mode": generated.manifest.mode,
                    "transport": generated.manifest.transport,
                    "interface_hash": generated.manifest.interface_hash,
                    "generator_version": generated.manifest.generator_version,
                    "files": generated.manifest.files
                })
            );
        }
        "check" => {
            verify_sdk_dir(&out, &generated)?;
            println!(
                "{}",
                json!({
                    "ok": true,
                    "out": out.to_string_lossy(),
                    "language": generated.manifest.language,
                    "interface_hash": generated.manifest.interface_hash,
                    "files": generated.manifest.files.len()
                })
            );
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn permission_command(args: &[String], method: &str) -> Result<(), String> {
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
    let payload = json!({
        "plugin_id": plugin_id,
        "service": target_service
    });
    let response = control_raw(&socket, method, &payload)?;
    println!("{response}");
    Ok(())
}

fn plugin(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("plugin requires reload|rollback|unload|disable|enable|status".into());
    }
    match args[0].as_str() {
        "reload" => plugin_reload(&args[1..]),
        "rollback" => plugin_simple(&args[1..], "plugin.rollback", false),
        "enable" => plugin_simple(&args[1..], "plugin.enable", false),
        "unload" => plugin_simple(&args[1..], "plugin.unload", true),
        "disable" => plugin_simple(&args[1..], "plugin.disable", true),
        "status" => plugin_status(&args[1..]),
        "install" => install_cmd(&args[1..], false),
        "update" => install_cmd(&args[1..], true),
        "build" => build_cmd(&args[1..]),
        "admit" => plugin_admit(&args[1..]),
        other => Err(format!("unknown plugin command: {other}")),
    }
}

fn plugin_reload(args: &[String]) -> Result<(), String> {
    let mut plugin_id: Option<String> = None;
    let mut library: Option<String> = None;
    let mut manifest: Option<String> = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut reload_all = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--all" => reload_all = true,
            "--library" => {
                index += 1;
                library = Some(args.get(index).ok_or("--library requires a path")?.clone());
            }
            "--manifest" => {
                index += 1;
                manifest = Some(args.get(index).ok_or("--manifest requires a path")?.clone());
            }
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other if plugin_id.is_none() && !other.starts_with("--") => {
                plugin_id = Some(other.to_string());
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let payload = if reload_all {
        json!({"reload_all": true})
    } else {
        let plugin_id = plugin_id.ok_or("plugin reload requires <plugin-id> or --all")?;
        let mut payload = json!({"plugin_id": plugin_id});
        if let Some(library) = library {
            payload["library_path"] = json!(library);
        }
        if let Some(manifest) = manifest {
            payload["manifest_path"] = json!(manifest);
        }
        payload
    };
    let response = control_raw(&socket, "plugin.reload", &payload)?;
    println!("{response}");
    Ok(())
}

fn plugin_simple(args: &[String], method: &str, allow_force: bool) -> Result<(), String> {
    if args.is_empty() {
        return Err(format!("{method} requires <plugin-id>"));
    }
    let plugin_id = args[0].clone();
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut force = false;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--force" if allow_force => force = true,
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let payload = json!({"plugin_id": plugin_id, "force": force});
    let response = control_raw(&socket, method, &payload)?;
    println!("{response}");
    Ok(())
}

fn plugin_admit(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("plugin admit requires <plugin-id> --mount /system/<path>".into());
    }
    let plugin_id = args[0].clone();
    let mut mount: Option<String> = None;
    let mut library: Option<String> = None;
    let mut manifest: Option<String> = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--mount" => {
                index += 1;
                mount = Some(args.get(index).ok_or("--mount requires a path")?.clone());
            }
            "--library" => {
                index += 1;
                library = Some(args.get(index).ok_or("--library requires a path")?.clone());
            }
            "--manifest" => {
                index += 1;
                manifest = Some(args.get(index).ok_or("--manifest requires a path")?.clone());
            }
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let mount = mount.ok_or("plugin admit requires --mount /system/<path>")?;
    let mut payload = json!({"plugin_id": plugin_id, "mount": mount});
    if let Some(library) = library {
        payload["library_path"] = json!(library);
    }
    if let Some(manifest) = manifest {
        payload["manifest_path"] = json!(manifest);
    }
    let response = control_raw(&socket, "plugin.admit", &payload)?;
    println!("{response}");
    Ok(())
}

fn scope_command(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("scope requires list|get|set|remove".into());
    }
    let subcommand = args[0].as_str();
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut scope: Option<String> = None;
    let mut default_grants: Vec<String> = Vec::new();
    let mut required_trust: Option<String> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--default-grant" => {
                index += 1;
                default_grants.push(
                    args.get(index)
                        .ok_or("--default-grant requires a path")?
                        .clone(),
                );
            }
            "--default-grants" => {
                index += 1;
                let raw = args.get(index).ok_or("--default-grants requires paths")?;
                for item in raw.split(',') {
                    let item = item.trim();
                    if !item.is_empty() {
                        default_grants.push(item.to_string());
                    }
                }
            }
            "--trust" => {
                index += 1;
                required_trust = Some(args.get(index).ok_or("--trust requires a value")?.clone());
            }
            other if scope.is_none() && !other.starts_with("--") => {
                scope = Some(other.to_string());
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let payload = match subcommand {
        "list" => json!({}),
        "get" | "remove" => {
            let scope = scope.ok_or(format!("scope {subcommand} requires <path>"))?;
            json!({"scope": scope})
        }
        "set" => {
            let scope = scope.ok_or("scope set requires <path>")?;
            let mut payload = json!({"scope": scope, "default_grants": default_grants});
            if let Some(trust) = required_trust {
                payload["required_trust"] = json!(trust);
            }
            payload
        }
        other => return Err(format!("unknown scope command: {other}")),
    };
    let method = match subcommand {
        "list" => "scope.list",
        "get" => "scope.get",
        "set" => "scope.set",
        "remove" => "scope.remove",
        _ => unreachable!(),
    };
    let response = control_raw(&socket, method, &payload)?;
    println!("{response}");
    Ok(())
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
    let response = control_raw(&socket, "status", &json!({}))?;
    println!("{response}");
    Ok(())
}

fn snapshot(args: &[String]) -> Result<(), String> {
    let mut socket = PathBuf::from(".clevis-control.sock");
    let subcommand = if args
        .first()
        .map(|value| !value.starts_with("--"))
        .unwrap_or(false)
    {
        args[0].clone()
    } else {
        "current".into()
    };
    let start = if subcommand == "current" { 0 } else { 1 };
    let rest = &args[start..];
    match subcommand.as_str() {
        "current" => {
            scan_socket(rest, &mut socket)?;
            let response = control_raw(&socket, "snapshot.current", &json!({}))?;
            println!("{response}");
        }
        "list" => {
            let mut limit = 20u32;
            let mut index = 0;
            while index < rest.len() {
                match rest[index].as_str() {
                    "--socket" => {
                        index += 1;
                        socket = PathBuf::from(rest.get(index).ok_or("--socket requires a path")?);
                    }
                    "--limit" => {
                        index += 1;
                        let raw = rest.get(index).ok_or("--limit requires a value")?;
                        limit = raw.parse().map_err(|_| format!("invalid limit: {raw}"))?;
                    }
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let response = control_raw(&socket, "snapshot.list", &json!({"limit": limit}))?;
            println!("{response}");
        }
        "show" => {
            let mut seq: Option<u64> = None;
            let mut index = 0;
            while index < rest.len() {
                match rest[index].as_str() {
                    "--socket" => {
                        index += 1;
                        socket = PathBuf::from(rest.get(index).ok_or("--socket requires a path")?);
                    }
                    "--seq" => {
                        index += 1;
                        let raw = rest.get(index).ok_or("--seq requires a value")?;
                        seq = Some(raw.parse().map_err(|_| format!("invalid seq: {raw}"))?);
                    }
                    other if seq.is_none() && !other.starts_with("--") => {
                        seq = Some(other.parse().map_err(|_| format!("invalid seq: {other}"))?);
                    }
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let payload = match seq {
                Some(seq) => json!({"seq": seq}),
                None => json!({}),
            };
            let response = control_raw(&socket, "snapshot.get", &payload)?;
            println!("{response}");
        }
        "diff" => {
            let mut from: Option<u64> = None;
            let mut to: Option<u64> = None;
            let mut positional = Vec::new();
            let mut index = 0;
            while index < rest.len() {
                match rest[index].as_str() {
                    "--socket" => {
                        index += 1;
                        socket = PathBuf::from(rest.get(index).ok_or("--socket requires a path")?);
                    }
                    "--from" => {
                        index += 1;
                        let raw = rest.get(index).ok_or("--from requires a value")?;
                        from = Some(raw.parse().map_err(|_| format!("invalid from: {raw}"))?);
                    }
                    "--to" => {
                        index += 1;
                        let raw = rest.get(index).ok_or("--to requires a value")?;
                        to = Some(raw.parse().map_err(|_| format!("invalid to: {raw}"))?);
                    }
                    other if !other.starts_with("--") => positional.push(other.to_string()),
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            if from.is_none() {
                from = positional
                    .first()
                    .map(|value| value.parse().map_err(|_| format!("invalid from: {value}")))
                    .transpose()?;
            }
            if to.is_none() {
                to = positional
                    .get(1)
                    .map(|value| value.parse().map_err(|_| format!("invalid to: {value}")))
                    .transpose()?;
            }
            let from = from.ok_or("snapshot diff requires <from> <to>")?;
            let to = to.ok_or("snapshot diff requires <from> <to>")?;
            let response = control_raw(&socket, "snapshot.diff", &json!({"from": from, "to": to}))?;
            println!("{response}");
        }
        "replay" | "restore" => {
            let mut seq: Option<u64> = None;
            let mut dry_run = subcommand == "replay";
            let mut index = 0;
            while index < rest.len() {
                match rest[index].as_str() {
                    "--socket" => {
                        index += 1;
                        socket = PathBuf::from(rest.get(index).ok_or("--socket requires a path")?);
                    }
                    "--dry-run" => dry_run = true,
                    other if seq.is_none() && !other.starts_with("--") => {
                        seq = Some(other.parse().map_err(|_| format!("invalid seq: {other}"))?);
                    }
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let seq = seq.ok_or("snapshot replay/restore requires <seq>")?;
            let response = control_raw(
                &socket,
                "snapshot.restore",
                &json!({"seq": seq, "dry_run": dry_run}),
            )?;
            println!("{response}");
        }
        other => return Err(format!("unknown snapshot command: {other}")),
    }
    Ok(())
}

fn scan_socket(args: &[String], socket: &mut PathBuf) -> Result<(), String> {
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                *socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    Ok(())
}

fn apply(args: &[String]) -> Result<(), String> {
    let mut file: Option<PathBuf> = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut dry_run = false;
    let mut prune = false;
    let mut namespace: Option<String> = None;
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
            "--dry-run" => dry_run = true,
            "--prune" => prune = true,
            "--namespace" => {
                index += 1;
                namespace = Some(
                    args.get(index)
                        .ok_or("--namespace requires a value")?
                        .clone(),
                );
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let file = file.ok_or("apply requires -f FILE")?;
    let yaml = std::fs::read_to_string(&file)
        .map_err(|error| format!("read {}: {error}", file.display()))?;
    let payload = serde_json::to_vec(&json!({
        "yaml": yaml,
        "namespace": namespace,
        "prune": prune,
        "dryRun": dry_run
    }))
    .map_err(|e| e.to_string())?;
    let response = control_request(&socket, "/system/host/apply", "apply", payload)?;
    print_response(response)
}

fn audit(args: &[String]) -> Result<(), String> {
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut limit = 50u32;
    let mut plugin_id: Option<String> = None;
    let mut action: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--limit" => {
                index += 1;
                let raw = args.get(index).ok_or("--limit requires a value")?;
                limit = raw.parse().map_err(|_| format!("invalid limit: {raw}"))?;
            }
            "--plugin-id" => {
                index += 1;
                plugin_id = Some(
                    args.get(index)
                        .ok_or("--plugin-id requires a value")?
                        .clone(),
                );
            }
            "--action" => {
                index += 1;
                action = Some(args.get(index).ok_or("--action requires a value")?.clone());
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let mut payload = json!({"limit": limit});
    if let Some(plugin_id) = plugin_id {
        payload["plugin_id"] = json!(plugin_id);
    }
    if let Some(action) = action {
        payload["action"] = json!(action);
    }
    let response = control_raw(&socket, "audit.list", &payload)?;
    println!("{response}");
    Ok(())
}

fn config(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("config requires get|set|reload".into());
    }
    match args[0].as_str() {
        "get" => {
            if args.len() < 2 {
                return Err("config get requires <plugin-id>".into());
            }
            let plugin_id = args[1].clone();
            let mut socket = PathBuf::from(".clevis-control.sock");
            scan_socket(&args[2..], &mut socket)?;
            let response = control_raw(&socket, "config.get", &json!({"plugin_id": plugin_id}))?;
            println!("{response}");
            Ok(())
        }
        "set" => {
            if args.len() < 2 {
                return Err("config set requires <plugin-id>".into());
            }
            let plugin_id = args[1].clone();
            let mut socket = PathBuf::from(".clevis-control.sock");
            let mut file: Option<PathBuf> = None;
            let mut text: Option<String> = None;
            let mut reload = true;
            let mut index = 2;
            while index < args.len() {
                match args[index].as_str() {
                    "--socket" => {
                        index += 1;
                        socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
                    }
                    "--file" => {
                        index += 1;
                        file = Some(PathBuf::from(
                            args.get(index).ok_or("--file requires a path")?,
                        ));
                    }
                    "--json" => {
                        index += 1;
                        text = Some(args.get(index).ok_or("--json requires a value")?.clone());
                    }
                    "--no-reload" => reload = false,
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let config_text = match (file, text) {
                (Some(file), _) => std::fs::read_to_string(&file)
                    .map_err(|e| format!("read {}: {e}", file.display()))?,
                (None, Some(text)) => text,
                (None, None) => return Err("config set requires --file or --json".into()),
            };
            let payload = json!({
                "plugin_id": plugin_id,
                "config": config_text,
                "reload": reload
            });
            let response = control_raw(&socket, "config.set", &payload)?;
            println!("{response}");
            Ok(())
        }
        "reload" => {
            let mut socket = PathBuf::from(".clevis-control.sock");
            scan_socket(&args[1..], &mut socket)?;
            let response = control_raw(&socket, "config.reload", &json!({}))?;
            println!("{response}");
            Ok(())
        }
        other => Err(format!("unknown config command: {other}")),
    }
}

fn call(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("call requires <service> <method>".into());
    }
    let service = args[0].clone();
    let method = args[1].clone();
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut payload_text: Option<String> = None;
    let mut payload_hex: Option<String> = None;
    let mut caller = "cli".to_string();
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--payload" => {
                index += 1;
                payload_text = Some(args.get(index).ok_or("--payload requires a value")?.clone());
            }
            "--hex" => {
                index += 1;
                payload_hex = Some(args.get(index).ok_or("--hex requires a value")?.clone());
            }
            "--as" => {
                index += 1;
                caller = args.get(index).ok_or("--as requires a value")?.clone();
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let mut payload = json!({"service": service, "method": method, "caller": caller});
    if let Some(text) = payload_text {
        payload["payload"] = json!(text);
    }
    if let Some(hex) = payload_hex {
        payload["payload_hex"] = json!(hex);
    }
    let response = control_raw(&socket, "call", &payload)?;
    println!("{response}");
    Ok(())
}

fn migrate(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) != Some("status") {
        return Err("migrate requires status".into());
    }
    let mut socket = PathBuf::from(".clevis-control.sock");
    scan_socket(&args[1..], &mut socket)?;
    let response = control_raw(&socket, "migrate.status", &json!({}))?;
    println!("{response}");
    Ok(())
}

fn build_cmd(args: &[String]) -> Result<(), String> {
    let mut source: Option<String> = None;
    let mut out = PathBuf::from("artifacts");
    let mut backend: Option<String> = None;
    let mut rev: Option<String> = None;
    let mut allow_npm_scripts = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--out" => {
                index += 1;
                out = PathBuf::from(args.get(index).ok_or("--out requires a path")?);
            }
            "--backend" => {
                index += 1;
                backend = Some(args.get(index).ok_or("--backend requires a value")?.clone());
            }
            "--rev" => {
                index += 1;
                rev = Some(args.get(index).ok_or("--rev requires a value")?.clone());
            }
            "--allow-npm-scripts" => allow_npm_scripts = true,
            other if source.is_none() && !other.starts_with("--") => {
                source = Some(other.to_string())
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let source = source.ok_or("build requires <source>")?;
    let request = BuildRequest {
        source,
        out_dir: out,
        backend,
        git_rev: rev,
        allow_npm_scripts,
    };
    let artifact = build_plugin(&request)?;
    println!(
        "{}",
        json!({
            "artifactDir": artifact.artifact_dir.to_string_lossy(),
            "pluginId": artifact.plugin_id,
            "version": artifact.version,
            "artifactHash": artifact.artifact_hash,
            "interfaceHash": format!("{:016x}", artifact.interface_hash),
            "libraryPath": artifact.library_path.to_string_lossy(),
            "manifestPath": artifact.manifest_path.to_string_lossy(),
            "backend": artifact.backend,
            "provenance": artifact.provenance
        })
    );
    Ok(())
}

fn install_cmd(args: &[String], update: bool) -> Result<(), String> {
    let mut source: Option<String> = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            other if source.is_none() && !other.starts_with("--") => {
                source = Some(other.to_string())
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    let source = source.ok_or("install/update requires <package-dir>")?;
    let source =
        std::fs::canonicalize(&source).map_err(|e| format!("resolve package dir {source}: {e}"))?;
    let method = if update {
        "plugin.update"
    } else {
        "plugin.install"
    };
    let response = control_raw(
        &socket,
        method,
        &json!({"source": source.to_string_lossy()}),
    )?;
    println!("{response}");
    Ok(())
}

fn backend(args: &[String]) -> Result<(), String> {
    if args.is_empty() || args[0] == "list" {
        println!(
            "{}",
            serde_json::to_string(&list_backends()).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if args[0] == "info" {
        let name = args.get(1).ok_or("backend info requires <name>")?;
        let backends = list_backends();
        let info = backends
            .into_iter()
            .find(|item| &item.name == name)
            .ok_or_else(|| format!("unknown backend: {name}"))?;
        println!(
            "{}",
            serde_json::to_string(&info).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if args[0] == "capabilities" {
        let mut socket = PathBuf::from(".clevis-control.sock");
        scan_socket(&args[1..], &mut socket)?;
        let response = control_raw(&socket, "backend.list", &json!({}))?;
        println!("{response}");
        return Ok(());
    }
    Err(format!("unknown backend command: {}", args[0]))
}

fn trust(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("trust requires keygen|sign|verify|verify-file".into());
    }
    match args[0].as_str() {
        "keygen" => {
            let mut out: Option<PathBuf> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--out" => {
                        index += 1;
                        out = Some(PathBuf::from(
                            args.get(index).ok_or("--out requires a path")?,
                        ));
                    }
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let out = out.ok_or("trust keygen requires --out FILE")?;
            let key = SecretKey::generate().map_err(|e| e.to_string())?;
            key.save_file(&out).map_err(|e| e.to_string())?;
            let public = key.public_key();
            let public_path = format!("{}.pub", out.to_string_lossy());
            std::fs::write(&public_path, format!("{}\n", public.to_hex()))
                .map_err(|e| e.to_string())?;
            println!(
                "{}",
                json!({
                    "secret_key_file": out.to_string_lossy(),
                    "public_key_file": public_path,
                    "public_key": public.to_hex(),
                    "fingerprint": public.fingerprint()
                })
            );
            Ok(())
        }
        "sign" => {
            if args.len() < 2 {
                return Err("trust sign requires <library>".into());
            }
            let library = PathBuf::from(&args[1]);
            let mut key_path: Option<PathBuf> = None;
            let mut out: Option<PathBuf> = None;
            let mut index = 2;
            while index < args.len() {
                match args[index].as_str() {
                    "--key" => {
                        index += 1;
                        key_path = Some(PathBuf::from(
                            args.get(index).ok_or("--key requires a path")?,
                        ));
                    }
                    "--out" => {
                        index += 1;
                        out = Some(PathBuf::from(
                            args.get(index).ok_or("--out requires a path")?,
                        ));
                    }
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let key_path = key_path.ok_or("trust sign requires --key FILE")?;
            let key = SecretKey::load_file(&key_path).map_err(|e| e.to_string())?;
            let signature = clevis_trust::sign_library(&library, &key, out.as_deref())
                .map_err(|e| e.to_string())?;
            let hash = clevis_trust::artifact_hash_hex(&library).map_err(|e| e.to_string())?;
            println!(
                "{}",
                json!({
                    "library": library.to_string_lossy(),
                    "signature": signature.to_string_lossy(),
                    "artifact_hash": hash,
                    "signer": key.public_key().fingerprint()
                })
            );
            Ok(())
        }
        "verify" => {
            if args.len() < 2 {
                return Err("trust verify requires <plugin-id>".into());
            }
            let plugin_id = args[1].clone();
            let mut socket = PathBuf::from(".clevis-control.sock");
            scan_socket(&args[2..], &mut socket)?;
            let response = control_raw(&socket, "trust.verify", &json!({"plugin_id": plugin_id}))?;
            println!("{response}");
            Ok(())
        }
        "verify-file" => {
            if args.len() < 2 {
                return Err("trust verify-file requires <library>".into());
            }
            let library = PathBuf::from(&args[1]);
            let mut pubkey_path: Option<PathBuf> = None;
            let mut sig_path: Option<PathBuf> = None;
            let mut index = 2;
            while index < args.len() {
                match args[index].as_str() {
                    "--pubkey" => {
                        index += 1;
                        pubkey_path = Some(PathBuf::from(
                            args.get(index).ok_or("--pubkey requires a path")?,
                        ));
                    }
                    "--sig" => {
                        index += 1;
                        sig_path = Some(PathBuf::from(
                            args.get(index).ok_or("--sig requires a path")?,
                        ));
                    }
                    other => return Err(format!("unknown option: {other}")),
                }
                index += 1;
            }
            let pubkey_path = pubkey_path.ok_or("trust verify-file requires --pubkey FILE")?;
            let public = PublicKey::load_file(&pubkey_path).map_err(|e| e.to_string())?;
            let sig_path = sig_path.unwrap_or_else(|| clevis_trust::signature_path(&library));
            let signature = std::fs::read(&sig_path).map_err(|e| e.to_string())?;
            let data = std::fs::read(&library).map_err(|e| e.to_string())?;
            public
                .verify(&data, &signature)
                .map_err(|e| e.to_string())?;
            let hash = clevis_trust::artifact_hash_hex(&library).map_err(|e| e.to_string())?;
            println!(
                "{}",
                json!({
                    "verified": true,
                    "library": library.to_string_lossy(),
                    "artifact_hash": hash,
                    "signer": public.fingerprint()
                })
            );
            Ok(())
        }
        other => Err(format!("unknown trust command: {other}")),
    }
}

fn tui_command(args: &[String]) -> Result<(), String> {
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

pub(crate) fn control_request(
    socket: &Path,
    service: &str,
    method: &str,
    payload: Vec<u8>,
) -> Result<RpcResponse, String> {
    let request = RpcRequest {
        version: RPC_VERSION,
        id: 1,
        service: service.into(),
        method: method.into(),
        payload,
    };
    let envelope = ControlEnvelope {
        protocol: CONTROL_PROTOCOL_VERSION,
        token: resolve_token(socket),
        request,
    };
    let envelope_bytes = encode_control(&envelope).map_err(|e| e.to_string())?;
    let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&(envelope_bytes.len() as u64).to_be_bytes())
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&envelope_bytes)
        .map_err(|e| e.to_string())?;
    let mut len_bytes = [0u8; 8];
    stream
        .read_exact(&mut len_bytes)
        .map_err(|e| e.to_string())?;
    let len = u64::from_be_bytes(len_bytes);
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err("invalid control response length".into());
    }
    let mut response_bytes = vec![0u8; len as usize];
    stream
        .read_exact(&mut response_bytes)
        .map_err(|e| e.to_string())?;
    let response = decode_response(&response_bytes).map_err(|e| e.to_string())?;
    if response.id != envelope.request.id {
        return Err(format!(
            "response id mismatch: expected {}, got {}",
            envelope.request.id, response.id
        ));
    }
    Ok(response)
}

fn control_raw(socket: &Path, method: &str, payload: &serde_json::Value) -> Result<String, String> {
    let bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let response = control_request(socket, "/system/host/control", method, bytes)?;
    if !response.ok {
        return Err(response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "control request failed".into()));
    }
    Ok(String::from_utf8_lossy(&response.payload).into_owned())
}

fn print_response(response: RpcResponse) -> Result<(), String> {
    if !response.ok {
        return Err(response
            .error
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|| "command failed".into()));
    }
    println!("{}", String::from_utf8_lossy(&response.payload));
    Ok(())
}

pub(crate) fn _unused_encodings(_: &[u8]) {
    let _ = (encode_request, hex_encode);
}
