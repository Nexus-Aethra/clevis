use crate::*;
use clevis_package::{build_packages, render_desktop_entry, PackageBuildOptions, PackageFormat};
use clevis_registry::{
    sanitize_package_component, RegistryListRequest, RegistryListResponse, RegistryRegisterRequest,
    RegistryResolveRequest, RegistryResolveResponse, REGISTRY_SERVICE,
};
use clevis_rpc::{decode_typed, encode_typed};
use clevis_trust::hex_decode;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::fs;

pub(crate) fn registry(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("list") => registry_list(&args[1..]),
        Some("show") => registry_show(&args[1..]),
        Some("register") => registry_register(&args[1..]),
        Some("package") => registry_package(&args[1..]),
        Some("desktop") => registry_desktop(&args[1..]),
        Some("--help" | "-h") => {
            println!("clevis registry list|show|register|package|desktop ...");
            Ok(())
        }
        _ => Err("registry requires list, show, register, package or desktop".into()),
    }
}

pub(crate) fn launch(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--help") {
        println!("clevis launch <registry-entry-id> [--socket PATH]");
        return Ok(());
    }
    let id = args
        .first()
        .filter(|value| !value.starts_with("--"))
        .cloned()
        .ok_or("launch requires <registry-entry-id>")?;
    let mut socket = PathBuf::from(".clevis-control.sock");
    scan_socket(&args[1..], &mut socket)?;
    let response = control_raw(&socket, "launch", &json!({ "id": id }))?;
    println!("{response}");
    Ok(())
}

pub(crate) fn autostart(args: &[String]) -> Result<(), String> {
    let usage = "clevis autostart list|enable <entry-id>|disable <entry-id> [--socket PATH]";
    let Some(action) = args.first().map(String::as_str) else {
        return Err("autostart requires list, enable or disable".into());
    };
    if matches!(action, "--help" | "-h") {
        println!("{usage}");
        return Ok(());
    }
    let action = match action {
        "list" => "list",
        "enable" => "enable",
        "disable" | "remove" => "disable",
        other => return Err(format!("unknown autostart action: {other}")),
    };
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut id: Option<String> = None;
    let mut source: Option<String> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--source" => {
                index += 1;
                source = Some(args.get(index).ok_or("--source requires a value")?.clone());
            }
            "--help" | "-h" => {
                println!("{usage}");
                return Ok(());
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown autostart option: {other}"));
            }
            value => {
                if id.is_some() {
                    return Err("only one entry id may be supplied".into());
                }
                id = Some(value.to_string());
            }
        }
        index += 1;
    }
    let response = match action {
        "list" => {
            if id.is_some() {
                return Err("autostart list does not take an entry id".into());
            }
            control_raw(&socket, "autostart.list", &json!({}))?
        }
        "enable" => {
            let id = id.ok_or("autostart enable requires <entry-id>")?;
            let mut payload = json!({ "id": id });
            if let Some(source) = source {
                payload["source"] = json!(source);
            }
            control_raw(&socket, "autostart.enable", &payload)?
        }
        "disable" => {
            let id = id.ok_or("autostart disable requires <entry-id>")?;
            control_raw(&socket, "autostart.disable", &json!({ "id": id }))?
        }
        _ => return Err("autostart requires list, enable or disable".into()),
    };
    match serde_json::from_str::<Value>(&response) {
        Ok(value) => println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        ),
        Err(_) => println!("{response}"),
    }
    Ok(())
}

fn registry_list(args: &[String]) -> Result<(), String> {
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut owner = String::new();
    let mut kind = String::new();
    let mut prefix = String::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--owner" => {
                index += 1;
                owner = args.get(index).ok_or("--owner requires a value")?.clone();
            }
            "--kind" => {
                index += 1;
                kind = args.get(index).ok_or("--kind requires a value")?.clone();
            }
            "--prefix" => {
                index += 1;
                prefix = args.get(index).ok_or("--prefix requires a value")?.clone();
            }
            other => return Err(format!("unknown registry list option: {other}")),
        }
        index += 1;
    }
    let response: RegistryListResponse = call_registry(
        &socket,
        "list",
        &RegistryListRequest {
            owner,
            kind,
            prefix,
        },
    )?;
    println!(
        "{}",
        serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn registry_show(args: &[String]) -> Result<(), String> {
    let id = args
        .first()
        .filter(|value| !value.starts_with("--"))
        .cloned()
        .ok_or("registry show requires <entry-id>")?;
    let mut socket = PathBuf::from(".clevis-control.sock");
    scan_socket(&args[1..], &mut socket)?;
    let response: RegistryResolveResponse =
        call_registry(&socket, "resolve", &RegistryResolveRequest { id })?;
    if !response.found {
        return Err("registry entry not found".into());
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&response.entry).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn registry_register(args: &[String]) -> Result<(), String> {
    let mut file: Option<PathBuf> = None;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut caller = "cli".to_string();
    let mut icon: Option<Vec<u8>> = None;
    let mut payload_hex: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--file" => {
                index += 1;
                file = Some(PathBuf::from(
                    args.get(index).ok_or("--file requires a path")?,
                ));
            }
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--as" => {
                index += 1;
                caller = args.get(index).ok_or("--as requires a value")?.clone();
            }
            "--icon" => {
                index += 1;
                let path = args.get(index).ok_or("--icon requires a path")?;
                icon = Some(fs::read(path).map_err(|error| format!("read {path}: {error}"))?);
            }
            "--payload-hex" => {
                index += 1;
                payload_hex = Some(
                    args.get(index)
                        .ok_or("--payload-hex requires a value")?
                        .clone(),
                );
            }
            other => return Err(format!("unknown registry register option: {other}")),
        }
        index += 1;
    }
    let file = file.ok_or("registry register requires --file FILE")?;
    let text =
        fs::read_to_string(&file).map_err(|error| format!("read {}: {error}", file.display()))?;
    let mut request: RegistryRegisterRequest = serde_json::from_str(&text)
        .map_err(|error| format!("parse {}: {error}", file.display()))?;
    if let Some(icon) = icon {
        request.icon_png = icon;
    }
    if let Some(hex) = payload_hex {
        request.payload = hex_decode(&hex).map_err(|error| error.to_string())?;
    }
    let ok: bool = call_registry_as(&socket, &caller, "register", &request)?;
    println!("{}", json!({ "ok": ok }));
    Ok(())
}

fn registry_package(args: &[String]) -> Result<(), String> {
    let id = args
        .first()
        .filter(|value| !value.starts_with("--"))
        .cloned()
        .ok_or("registry package requires <entry-id>")?;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut out = PathBuf::from("dist");
    let mut formats = vec![PackageFormat::Portable];
    let mut clevis_binary = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut windows_clevis_binary = None;
    let mut launch_socket: Option<String> = None;
    let mut autostart_dir: Option<PathBuf> = None;
    let mut name = None;
    let mut version = None;
    let mut release = "1".to_string();
    let mut vendor = None;
    let mut homepage = None;
    let mut license = None;
    let mut icon_png = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--launch-socket" => {
                index += 1;
                launch_socket = Some(
                    args.get(index)
                        .ok_or("--launch-socket requires a value")?
                        .clone(),
                );
            }
            "--out" => {
                index += 1;
                out = PathBuf::from(args.get(index).ok_or("--out requires a path")?);
            }
            "--autostart-dir" => {
                index += 1;
                autostart_dir = Some(PathBuf::from(
                    args.get(index).ok_or("--autostart-dir requires a path")?,
                ));
            }
            "--format" => {
                index += 1;
                let raw = args.get(index).ok_or("--format requires a value")?;
                formats = parse_formats(raw)?;
            }
            "--clevis-bin" => {
                index += 1;
                clevis_binary =
                    PathBuf::from(args.get(index).ok_or("--clevis-bin requires a path")?);
            }
            "--windows-clevis" => {
                index += 1;
                windows_clevis_binary = Some(PathBuf::from(
                    args.get(index).ok_or("--windows-clevis requires a path")?,
                ));
            }
            "--icon" => {
                index += 1;
                let path = args.get(index).ok_or("--icon requires a path")?;
                icon_png = Some(fs::read(path).map_err(|error| format!("read {path}: {error}"))?);
            }
            "--name" => {
                index += 1;
                name = Some(args.get(index).ok_or("--name requires a value")?.clone());
            }
            "--version" => {
                index += 1;
                version = Some(args.get(index).ok_or("--version requires a value")?.clone());
            }
            "--release" => {
                index += 1;
                release = args.get(index).ok_or("--release requires a value")?.clone();
            }
            "--vendor" => {
                index += 1;
                vendor = Some(args.get(index).ok_or("--vendor requires a value")?.clone());
            }
            "--homepage" => {
                index += 1;
                homepage = Some(
                    args.get(index)
                        .ok_or("--homepage requires a value")?
                        .clone(),
                );
            }
            "--license" => {
                index += 1;
                license = Some(args.get(index).ok_or("--license requires a value")?.clone());
            }
            other => return Err(format!("unknown registry package option: {other}")),
        }
        index += 1;
    }
    let resolved: RegistryResolveResponse =
        call_registry(&socket, "resolve", &RegistryResolveRequest { id })?;
    if !resolved.found {
        return Err("registry entry not found".into());
    }
    let autostart_dir = match autostart_dir {
        Some(path) => path,
        None => {
            let raw = control_raw(&socket, "autostart.list", &json!({}))?;
            let value: Value = serde_json::from_str(&raw)
                .map_err(|error| format!("parse autostart.list response: {error}"))?;
            let directory = value
                .get("directory")
                .and_then(Value::as_str)
                .filter(|directory| !directory.is_empty())
                .ok_or("autostart.list response missing directory")?;
            PathBuf::from(directory)
        }
    };
    let options = PackageBuildOptions {
        out_dir: out,
        clevis_binary,
        socket: launch_socket.unwrap_or_else(|| socket.to_string_lossy().into_owned()),
        name,
        version,
        release,
        vendor,
        homepage,
        license,
        icon_png,
        windows_clevis_binary,
        autostart_dir,
    };
    let built = build_packages(&resolved.entry, &formats, &options)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&built).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn registry_desktop(args: &[String]) -> Result<(), String> {
    let id = args
        .first()
        .filter(|value| !value.starts_with("--"))
        .cloned()
        .ok_or("registry desktop requires <entry-id>")?;
    let mut socket = PathBuf::from(".clevis-control.sock");
    let mut prefix: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--prefix" => {
                index += 1;
                prefix = Some(args.get(index).ok_or("--prefix requires a path")?.clone());
            }
            "--out" => {
                index += 1;
                out = Some(PathBuf::from(
                    args.get(index).ok_or("--out requires a path")?,
                ));
            }
            other => return Err(format!("unknown registry desktop option: {other}")),
        }
        index += 1;
    }
    let resolved: RegistryResolveResponse =
        call_registry(&socket, "resolve", &RegistryResolveRequest { id })?;
    if !resolved.found {
        return Err("registry entry not found".into());
    }
    let slug = sanitize_package_component(&resolved.entry.id);
    let prefix = prefix.unwrap_or_else(|| format!("/opt/clevis/entries/{slug}"));
    let out = out.unwrap_or_else(|| PathBuf::from(format!("{slug}.desktop")));
    fs::write(&out, render_desktop_entry(&resolved.entry, &prefix))
        .map_err(|error| format!("write {}: {error}", out.display()))?;
    println!(
        "{}",
        json!({ "ok": true, "path": out.to_string_lossy(), "prefix": prefix })
    );
    Ok(())
}

fn parse_formats(raw: &str) -> Result<Vec<PackageFormat>, String> {
    let mut formats = Vec::new();
    for value in raw.split(',') {
        let value = value.trim();
        if value.eq_ignore_ascii_case("all") {
            formats = vec![
                PackageFormat::Deb,
                PackageFormat::Rpm,
                PackageFormat::Windows,
                PackageFormat::Portable,
            ];
            continue;
        }
        let format = PackageFormat::parse(value)?;
        if !formats.contains(&format) {
            formats.push(format);
        }
    }
    if formats.is_empty() {
        return Err("--format requires at least one format".into());
    }
    Ok(formats)
}

fn call_registry<R: DeserializeOwned>(
    socket: &Path,
    method: &str,
    request: &impl Serialize,
) -> Result<R, String> {
    call_registry_as(socket, "cli", method, request)
}

fn call_registry_as<R: DeserializeOwned>(
    socket: &Path,
    caller: &str,
    method: &str,
    request: &impl Serialize,
) -> Result<R, String> {
    let bytes = encode_typed(request).map_err(|error| error.to_string())?;
    let response = control_raw(
        socket,
        "call",
        &json!({
            "service": REGISTRY_SERVICE,
            "method": method,
            "caller": caller,
            "payload_hex": hex_encode(&bytes)
        }),
    )?;
    let wrapper: Value = serde_json::from_str(&response).map_err(|error| error.to_string())?;
    let payload_hex = wrapper
        .get("payload_hex")
        .and_then(Value::as_str)
        .ok_or("registry response has no payload_hex")?;
    let payload = hex_decode(payload_hex).map_err(|error| error.to_string())?;
    decode_typed(&payload).map_err(|error| error.to_string())
}
