use crate::cli_support::control_raw_v2;
use crate::*;

pub(crate) fn permission_command(args: &[String], method: &str) -> Result<(), String> {
    if args.len() < 2 {
        return Err(format!("{method} requires <plugin-id> and <service>"));
    }
    let plugin_id = args[0].clone();
    let target_service = args[1].clone();
    let mut socket = default_control_socket();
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

pub(crate) fn plugin(args: &[String]) -> Result<(), String> {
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
        "load" => plugin_load(&args[1..]),
        "catalog" => plugin_catalog(&args[1..]),
        "build" => build_cmd(&args[1..]),
        "admit" => plugin_admit(&args[1..]),
        other => Err(format!("unknown plugin command: {other}")),
    }
}

pub(crate) fn plugin_reload(args: &[String]) -> Result<(), String> {
    let mut plugin_id: Option<String> = None;
    let mut library: Option<String> = None;
    let mut manifest: Option<String> = None;
    let mut socket = default_control_socket();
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

pub(crate) fn plugin_simple(
    args: &[String],
    method: &str,
    allow_force: bool,
) -> Result<(), String> {
    if args.is_empty() {
        return Err(format!("{method} requires <plugin-id>"));
    }
    let plugin_id = args[0].clone();
    let mut socket = default_control_socket();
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

pub(crate) fn plugin_admit(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("plugin admit requires <plugin-id> --mount /system/<path>".into());
    }
    let plugin_id = args[0].clone();
    let mut mount: Option<String> = None;
    let mut library: Option<String> = None;
    let mut manifest: Option<String> = None;
    let mut socket = default_control_socket();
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

pub(crate) fn scope_command(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("scope requires list|get|set|remove".into());
    }
    let subcommand = args[0].as_str();
    let mut socket = default_control_socket();
    let mut scope: Option<String> = None;
    let mut default_grants: Vec<String> = Vec::new();
    let mut default_grants_set = false;
    let mut required_trust: Option<String> = None;
    let mut execution: Option<String> = None;
    let mut vkernel: Option<String> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                index += 1;
                socket = PathBuf::from(args.get(index).ok_or("--socket requires a path")?);
            }
            "--vkernel" => {
                index += 1;
                vkernel = Some(args.get(index).ok_or("--vkernel requires an id")?.clone());
            }
            "--execution" => {
                index += 1;
                execution = Some(
                    args.get(index)
                        .ok_or("--execution requires a target")?
                        .clone(),
                );
            }
            "--default-grant" => {
                index += 1;
                default_grants_set = true;
                default_grants.push(
                    args.get(index)
                        .ok_or("--default-grant requires a path")?
                        .clone(),
                );
            }
            "--default-grants" => {
                index += 1;
                default_grants_set = true;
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
        "list" => {
            let mut payload = json!({});
            if let Some(vkernel) = vkernel {
                payload["vkernel"] = json!(vkernel);
            }
            payload
        }
        "get" | "remove" => {
            let scope = scope.ok_or(format!("scope {subcommand} requires <path>"))?;
            let mut payload = json!({"scope": scope});
            if let Some(vkernel) = vkernel {
                payload["vkernel"] = json!(vkernel);
            }
            payload
        }
        "set" => {
            let scope = scope.ok_or("scope set requires <path>")?;
            let mut payload = json!({"scope": scope});
            if default_grants_set {
                payload["default_grants"] = json!(default_grants);
            }
            if let Some(trust) = required_trust {
                payload["required_trust"] = json!(trust);
            }
            if let Some(execution) = execution {
                payload["execution"] = json!(execution);
            }
            if let Some(vkernel) = vkernel {
                payload["vkernel"] = json!(vkernel);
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

pub(crate) fn plugin_status(args: &[String]) -> Result<(), String> {
    let mut socket = default_control_socket();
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

pub(crate) fn plugin_load(args: &[String]) -> Result<(), String> {
    let mut source: Option<String> = None;
    let mut message: Option<String> = None;
    let mut socket = default_control_socket();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--message" => {
                index += 1;
                message = Some(args.get(index).ok_or("--message requires a value")?.clone());
            }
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
    let source = source.ok_or("plugin load requires <package-dir>")?;
    let source = std::fs::canonicalize(&source)
        .map_err(|error| format!("resolve package dir {source}: {error}"))?;
    let mut payload = json!({"source": source.to_string_lossy()});
    if let Some(message) = message {
        payload["message"] = json!(message);
    }
    let response = control_raw_v2(&socket, None, "kernel.plugin_load", &payload)?;
    println!("{response}");
    Ok(())
}

pub(crate) fn plugin_catalog(args: &[String]) -> Result<(), String> {
    let mut socket = default_control_socket();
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
    let response = control_raw_v2(&socket, None, "kernel.plugins", &json!({}))?;
    println!("{response}");
    Ok(())
}

pub(crate) fn snapshot(args: &[String]) -> Result<(), String> {
    let mut socket = default_control_socket();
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

pub(crate) fn scan_socket(args: &[String], socket: &mut PathBuf) -> Result<(), String> {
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
