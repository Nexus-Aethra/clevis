use crate::cli_support::control_raw_v2;
use crate::*;
use clevis_repo::profile;
use serde_json::{json, Value};
use std::path::PathBuf;

const VKERNEL_HELP: &str =
    "usage: clevis vkernel [--socket PATH] [--config-root DIR | --config FILE] <command> [args]\n\
commands:\n\
  list                                list v-kernels and current selection\n\
  status <id>                         show one v-kernel (alias: get)\n\
  create <id> [--display-name NAME] [--kernel-services a,b] [--plugins a,b] [--disabled]\n\
  start <id> | stop <id>              start/stop a v-kernel runtime\n\
  enable <id> | disable <id>          enable/disable (disable stops a running v-kernel)\n\
  delete <id> [--purge-data]          soft delete (store retained) or purge store data\n\
  switch <id> | current               switch/read current default v-kernel\n\
  config get|set|delete <id> <plugin_id> [--value TEXT|--file FILE|--hex HEX]\n\
  grant|revoke <id> <plugin_id> <service>\n\
  install <id> <plugin_id>             install a kernel-repo plugin into this instance\n\
  uninstall <id> <plugin_id>           remove a plugin selection from this instance\n\
  backup <id> | restore <id> <BACKUP_PATH>\n\
  upgrade <id> [--revision N] [--plugins a,b] | rollback <id>\n\
  services                            kernel-public service registry status\n\
  gc [--execute] [--grace-ms MS] [--retain N] [--data-only|--repo-only]\n\
  call <id> <service> <method> [--payload TEXT|--hex HEX] [--as CALLER]\n\
  data <id> --request JSON | --request-file FILE\n\
global alias: clevis instance ... (compatibility alias; use vkernel)\n\
socket default: <data_dir>/run/clevis-host.sock from the profile, or --socket PATH";

#[derive(Debug, Default)]
struct Common {
    socket: Option<PathBuf>,
    config_root: Option<PathBuf>,
    config_file: Option<PathBuf>,
    target: Option<String>,
}

fn take_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn extract_common(args: &[String]) -> Result<(Common, Vec<String>), String> {
    let mut common = Common::default();
    let mut rest = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--socket" => {
                common.socket = Some(PathBuf::from(take_value(args, &mut index, "--socket")?))
            }
            "--config-root" => {
                common.config_root = Some(PathBuf::from(take_value(
                    args,
                    &mut index,
                    "--config-root",
                )?))
            }
            "--config" => {
                common.config_file = Some(PathBuf::from(take_value(args, &mut index, "--config")?))
            }
            "--vkernel" | "--instance" => {
                common.target = Some(take_value(args, &mut index, "--vkernel")?)
            }
            _ => rest.push(args[index].clone()),
        }
        index += 1;
    }
    if common.config_root.is_some() && common.config_file.is_some() {
        return Err("specify either --config-root DIR or --config FILE, not both".into());
    }
    Ok((common, rest))
}

fn resolve_socket(common: &Common) -> PathBuf {
    if let Some(socket) = &common.socket {
        return socket.clone();
    }
    if let Ok(socket) = std::env::var("CLEVIS_CONTROL_SOCKET") {
        if !socket.trim().is_empty() {
            return PathBuf::from(socket.trim());
        }
    }
    if let Ok(profile) =
        profile::open_profile(common.config_root.as_deref(), common.config_file.as_deref())
    {
        return profile.control_socket;
    }
    PathBuf::from(".clevis-control.sock")
}

fn default_target(common: &Common) -> Option<String> {
    if let Some(target) = &common.target {
        return Some(target.clone());
    }
    std::env::var("CLEVIS_VKERNEL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn print_v2(
    common: &Common,
    target: Option<&str>,
    method: &str,
    payload: &Value,
) -> Result<(), String> {
    let socket = resolve_socket(common);
    let text = control_raw_v2(&socket, target, method, payload)?;
    println!("{text}");
    Ok(())
}

pub(crate) fn init_command(args: &[String]) -> Result<(), String> {
    let (common, rest) = extract_common(args)?;
    let mut data_dir: Option<PathBuf> = None;
    let mut index = 0;
    while index < rest.len() {
        match rest[index].as_str() {
            "--data-dir" => {
                data_dir = Some(PathBuf::from(take_value(&rest, &mut index, "--data-dir")?));
            }
            "--json" => {}
            other if other.starts_with('-') => return Err(format!("unknown init option: {other}")),
            other => return Err(format!("unexpected init argument: {other}")),
        }
        index += 1;
    }
    let Some(data_dir) = data_dir else {
        return Err(
            "clevis init requires --data-dir <PATH> (no default data directory is chosen)".into(),
        );
    };
    let profile = profile::init_profile(
        common.config_root.as_deref(),
        common.config_file.as_deref(),
        &data_dir,
    )
    .map_err(|error| error.to_string())?;
    let value = json!({
        "initialized": true,
        "config_root": profile.config_root.to_string_lossy(),
        "config_file": profile.config_file.to_string_lossy(),
        "data_dir": profile.data_dir.to_string_lossy(),
        "control_socket": profile.control_socket.to_string_lossy(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
    );
    Ok(())
}

pub(crate) fn data_dir_command(args: &[String]) -> Result<(), String> {
    let (common, rest) = extract_common(args)?;
    let Some(action) = rest.first().map(String::as_str) else {
        return Err("usage: clevis data-dir show|status | migrate <NEW_PATH> [--config-root DIR|--config FILE]".into());
    };
    match action {
        "show" | "status" => {
            if rest.len() > 1 {
                return Err(format!("data-dir {action} takes no operands"));
            }
            let profile =
                profile::open_profile(common.config_root.as_deref(), common.config_file.as_deref())
                    .map_err(|error| error.to_string())?;
            let format = profile::read_layout_format(&profile.data_dir)
                .map_err(|error| error.to_string())?;
            let value = json!({
                "config_root": profile.config_root.to_string_lossy(),
                "config_file": profile.config_file.to_string_lossy(),
                "data_dir": profile.data_dir.to_string_lossy(),
                "control_socket": profile.control_socket.to_string_lossy(),
                "trust_policy": profile.trust_policy,
                "format_version": format.format_version,
                "root_kind": format.root_kind,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
            );
            Ok(())
        }
        "migrate" => {
            if rest.len() != 2 {
                return Err(
                    "usage: clevis data-dir migrate <NEW_PATH> [--config-root DIR|--config FILE]"
                        .into(),
                );
            }
            let outcome = profile::migrate_profile(
                common.config_root.as_deref(),
                common.config_file.as_deref(),
                std::path::Path::new(&rest[1]),
            )
            .map_err(|error| error.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&outcome).map_err(|error| error.to_string())?
            );
            Ok(())
        }
        "help" | "--help" | "-h" => {
            println!("usage: clevis data-dir show|status | migrate <NEW_PATH> [--config-root DIR|--config FILE]");
            Ok(())
        }
        other => Err(format!("unknown data-dir command: {other}")),
    }
}

fn parse_csv(raw: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("comma-separated list contains an empty item".into());
        }
        items.push(part.to_string());
    }
    if items.is_empty() {
        return Err("comma-separated list must not be empty".into());
    }
    Ok(items)
}

pub(crate) fn vkernel_command(args: &[String], legacy_alias: bool) -> Result<(), String> {
    if legacy_alias {
        eprintln!("warning: `clevis instance` is a compatibility alias; use `clevis vkernel`");
    }
    let (common, rest) = extract_common(args)?;
    let Some(command) = rest.first().map(String::as_str) else {
        println!("{VKERNEL_HELP}");
        return Ok(());
    };
    let operands: Vec<String> = rest[1..].to_vec();
    match command {
        "help" | "--help" | "-h" => {
            println!("{VKERNEL_HELP}");
            Ok(())
        }
        "list" => {
            if !operands.is_empty() {
                return Err("vkernel list takes no operands".into());
            }
            print_v2(&common, None, "vkernel.list", &json!({}))
        }
        "current" => {
            if !operands.is_empty() {
                return Err("vkernel current takes no operands".into());
            }
            print_v2(&common, None, "vkernel.current", &json!({}))
        }
        "status" | "get" => {
            if operands.len() > 1 {
                return Err("usage: clevis vkernel status <id>".into());
            }
            let target = operands
                .first()
                .cloned()
                .or_else(|| default_target(&common))
                .ok_or("vkernel status requires an id")?;
            print_v2(&common, Some(&target), "vkernel.status", &json!({}))
        }
        "create" => {
            let Some(id) = operands.first().cloned() else {
                return Err("usage: clevis vkernel create <id> [options]".into());
            };
            let mut display_name: Option<String> = None;
            let mut kernel_services: Option<Vec<String>> = None;
            let mut plugins: Option<Vec<String>> = None;
            let mut enabled = true;
            let mut index = 1;
            while index < operands.len() {
                match operands[index].as_str() {
                    "--display-name" => {
                        display_name = Some(take_value(&operands, &mut index, "--display-name")?)
                    }
                    "--kernel-services" => {
                        let raw = take_value(&operands, &mut index, "--kernel-services")?;
                        kernel_services = Some(parse_csv(&raw)?);
                    }
                    "--plugins" => {
                        let raw = take_value(&operands, &mut index, "--plugins")?;
                        plugins = Some(parse_csv(&raw)?);
                    }
                    "--disabled" => enabled = false,
                    other => return Err(format!("unknown vkernel create option: {other}")),
                }
                index += 1;
            }
            let mut payload = json!({"id": id, "enabled": enabled});
            if let Some(name) = display_name {
                payload["display_name"] = json!(name);
            }
            if let Some(services) = kernel_services {
                payload["kernel_services"] = json!(services);
            }
            if let Some(plugins) = plugins {
                payload["plugins"] = json!(plugins);
            }
            print_v2(&common, Some(&id), "vkernel.create", &payload)
        }
        "start" | "stop" | "enable" | "disable" => {
            if operands.len() > 1 {
                return Err(format!("usage: clevis vkernel {command} <id>"));
            }
            let target = operands
                .first()
                .cloned()
                .or_else(|| default_target(&common))
                .ok_or_else(|| format!("vkernel {command} requires an id"))?;
            print_v2(
                &common,
                Some(&target),
                &format!("vkernel.{command}"),
                &json!({}),
            )
        }
        "delete" | "destroy" | "remove" => {
            let mut target: Option<String> = None;
            let mut purge = false;
            let mut index = 0;
            while index < operands.len() {
                match operands[index].as_str() {
                    "--purge-data" | "--purge" => purge = true,
                    "--id" => target = Some(take_value(&operands, &mut index, "--id")?),
                    other if other.starts_with('-') => {
                        return Err(format!("unknown vkernel delete option: {other}"))
                    }
                    other => {
                        if target.is_some() {
                            return Err("vkernel delete takes at most one id".into());
                        }
                        target = Some(other.to_string());
                    }
                }
                index += 1;
            }
            let target = target
                .or_else(|| default_target(&common))
                .ok_or("vkernel delete requires an id")?;
            print_v2(
                &common,
                Some(&target),
                "vkernel.delete",
                &json!({"id": target, "purge_data": purge}),
            )
        }
        "switch" | "use" => {
            if operands.len() != 1 {
                return Err("usage: clevis vkernel switch <id>".into());
            }
            let id = &operands[0];
            print_v2(&common, Some(id), "vkernel.switch", &json!({"id": id}))
        }
        "grant" | "revoke" => {
            if operands.len() != 3 {
                return Err(format!(
                    "usage: clevis vkernel {command} <id> <plugin_id> <service>"
                ));
            }
            let (id, plugin_id, service) = (&operands[0], &operands[1], &operands[2]);
            print_v2(
                &common,
                Some(id),
                &format!("vkernel.{command}"),
                &json!({"vkernel": id, "plugin_id": plugin_id, "service": service}),
            )
        }
        "install" | "uninstall" => {
            if operands.len() != 2 {
                return Err(format!("usage: clevis vkernel {command} <id> <plugin_id>"));
            }
            let (id, plugin_id) = (&operands[0], &operands[1]);
            let method = if command == "install" {
                "vkernel.install"
            } else {
                "vkernel.uninstall"
            };
            print_v2(
                &common,
                Some(id),
                method,
                &json!({"id": id, "plugin_id": plugin_id}),
            )
        }
        "config" => vkernel_config(&common, &operands),
        "call" => vkernel_call(&common, &operands),
        "data" | "data-call" => vkernel_data(&common, &operands),
        "services" | "kernel-services" => {
            if !operands.is_empty() {
                return Err("vkernel services takes no operands".into());
            }
            print_v2(&common, None, "kernel.services", &json!({}))
        }
        "backup" => {
            if operands.len() != 1 {
                return Err("usage: clevis vkernel backup <id>".into());
            }
            let id = &operands[0];
            print_v2(&common, Some(id), "vkernel.backup", &json!({"id": id}))
        }
        "restore" => {
            if operands.len() != 2 {
                return Err("usage: clevis vkernel restore <id> <BACKUP_PATH>".into());
            }
            let id = &operands[0];
            print_v2(
                &common,
                Some(id),
                "vkernel.restore",
                &json!({"id": id, "path": operands[1]}),
            )
        }
        "upgrade" => {
            if operands.is_empty() {
                return Err(
                    "usage: clevis vkernel upgrade <id> [--revision N] [--plugins a,b]".into(),
                );
            }
            let id = operands[0].clone();
            let mut payload = json!({"id": id});
            let mut index = 1;
            while index < operands.len() {
                match operands[index].as_str() {
                    "--revision" => {
                        let raw = take_value(&operands, &mut index, "--revision")?;
                        let revision: u64 = raw
                            .parse()
                            .map_err(|_| format!("invalid --revision value: {raw}"))?;
                        payload["revision"] = json!(revision);
                    }
                    "--plugins" => {
                        let raw = take_value(&operands, &mut index, "--plugins")?;
                        payload["plugins"] = json!(parse_csv(&raw)?);
                    }
                    other => return Err(format!("unknown vkernel upgrade option: {other}")),
                }
                index += 1;
            }
            print_v2(&common, Some(&id), "vkernel.upgrade", &payload)
        }
        "rollback" => {
            if operands.len() != 1 {
                return Err("usage: clevis vkernel rollback <id>".into());
            }
            let id = &operands[0];
            print_v2(&common, Some(id), "vkernel.rollback", &json!({"id": id}))
        }
        "gc" => {
            let mut dry_run = true;
            let mut grace_ms: u64 = 0;
            let mut retain: Option<u64> = None;
            let mut repo: Option<bool> = None;
            let mut data: Option<bool> = None;
            let mut index = 0;
            while index < operands.len() {
                match operands[index].as_str() {
                    "--dry-run" => dry_run = true,
                    "--execute" | "--apply" => dry_run = false,
                    "--grace-ms" => {
                        let raw = take_value(&operands, &mut index, "--grace-ms")?;
                        grace_ms = raw
                            .parse()
                            .map_err(|_| format!("invalid --grace-ms value: {raw}"))?;
                    }
                    "--retain" => {
                        let raw = take_value(&operands, &mut index, "--retain")?;
                        retain = Some(
                            raw.parse()
                                .map_err(|_| format!("invalid --retain value: {raw}"))?,
                        );
                    }
                    "--data-only" => {
                        repo = Some(false);
                        data = Some(true);
                    }
                    "--repo-only" => {
                        repo = Some(true);
                        data = Some(false);
                    }
                    other => return Err(format!("unknown vkernel gc option: {other}")),
                }
                index += 1;
            }
            let mut payload = json!({
                "dry_run": dry_run,
                "grace_ms": grace_ms,
            });
            if let Some(retain) = retain {
                payload["retain"] = json!(retain);
            }
            if let Some(repo) = repo {
                payload["repo"] = json!(repo);
            }
            if let Some(data) = data {
                payload["data"] = json!(data);
            }
            print_v2(&common, None, "kernel.gc", &payload)
        }
        other => Err(format!(
            "unknown vkernel command: {other} (run `clevis vkernel help`)"
        )),
    }
}

fn vkernel_config(common: &Common, operands: &[String]) -> Result<(), String> {
    let Some(action) = operands.first().map(String::as_str) else {
        return Err("usage: clevis vkernel config get|set|delete <id> <plugin_id>".into());
    };
    match action {
        "get" => {
            if operands.len() != 3 {
                return Err("usage: clevis vkernel config get <id> <plugin_id>".into());
            }
            print_v2(
                common,
                Some(&operands[1]),
                "vkernel.config_get",
                &json!({"plugin_id": operands[2]}),
            )
        }
        "delete" => {
            if operands.len() != 3 {
                return Err("usage: clevis vkernel config delete <id> <plugin_id>".into());
            }
            print_v2(
                common,
                Some(&operands[1]),
                "vkernel.config_delete",
                &json!({"plugin_id": operands[2]}),
            )
        }
        "set" => {
            if operands.len() < 3 {
                return Err("usage: clevis vkernel config set <id> <plugin_id> (--value TEXT | --file FILE | --hex HEX)".into());
            }
            let id = operands[1].clone();
            let plugin_id = operands[2].clone();
            let mut value_text: Option<String> = None;
            let mut value_file: Option<PathBuf> = None;
            let mut value_hex: Option<String> = None;
            let mut index = 3;
            while index < operands.len() {
                match operands[index].as_str() {
                    "--value" | "--text" => {
                        value_text = Some(take_value(operands, &mut index, "--value")?)
                    }
                    "--file" => {
                        value_file =
                            Some(PathBuf::from(take_value(operands, &mut index, "--file")?))
                    }
                    "--hex" => value_hex = Some(take_value(operands, &mut index, "--hex")?),
                    other => return Err(format!("unknown vkernel config set option: {other}")),
                }
                index += 1;
            }
            let mut payload = json!({"vkernel": id, "plugin_id": plugin_id});
            if let Some(text) = value_text {
                payload["value"] = json!(text);
            } else if let Some(path) = value_file {
                let bytes = std::fs::read(&path)
                    .map_err(|error| format!("read {}: {error}", path.display()))?;
                match String::from_utf8(bytes) {
                    Ok(text) => payload["value"] = json!(text),
                    Err(error) => payload["value_hex"] = json!(hex_encode(error.as_bytes())),
                }
            } else if let Some(hex) = value_hex {
                payload["value_hex"] = json!(hex);
            } else {
                return Err("vkernel config set requires --value, --file or --hex".into());
            }
            print_v2(common, Some(&id), "vkernel.config_set", &payload)
        }
        other => Err(format!("unknown vkernel config action: {other}")),
    }
}

fn vkernel_call(common: &Common, operands: &[String]) -> Result<(), String> {
    if operands.len() < 3 {
        return Err("usage: clevis vkernel call <id> <service> <method> [--payload TEXT|--hex HEX] [--as CALLER]".into());
    }
    let id = operands[0].clone();
    let service = operands[1].clone();
    let method = operands[2].clone();
    let mut payload_text: Option<String> = None;
    let mut payload_hex: Option<String> = None;
    let mut caller = "cli".to_string();
    let mut index = 3;
    while index < operands.len() {
        match operands[index].as_str() {
            "--payload" => payload_text = Some(take_value(operands, &mut index, "--payload")?),
            "--hex" | "--payload-hex" => {
                payload_hex = Some(take_value(operands, &mut index, "--hex")?)
            }
            "--as" => caller = take_value(operands, &mut index, "--as")?,
            other => return Err(format!("unknown vkernel call option: {other}")),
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
    print_v2(common, Some(&id), "call", &payload)
}

fn vkernel_data(common: &Common, operands: &[String]) -> Result<(), String> {
    if operands.is_empty() {
        return Err("usage: clevis vkernel data <id> --request JSON | --request-file FILE".into());
    }
    let id = operands[0].clone();
    let mut request_text: Option<String> = None;
    let mut request_file: Option<PathBuf> = None;
    let mut index = 1;
    while index < operands.len() {
        match operands[index].as_str() {
            "--request" => request_text = Some(take_value(operands, &mut index, "--request")?),
            "--request-file" => {
                request_file = Some(PathBuf::from(take_value(
                    operands,
                    &mut index,
                    "--request-file",
                )?))
            }
            other => return Err(format!("unknown vkernel data option: {other}")),
        }
        index += 1;
    }
    let bytes = if let Some(text) = request_text {
        text.into_bytes()
    } else if let Some(path) = request_file {
        std::fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?
    } else {
        return Err("vkernel data requires --request JSON or --request-file FILE".into());
    };
    let socket = resolve_socket(common);
    let response = control_request_v2(
        &socket,
        Some(&id),
        "/system/host/control",
        "vkernel.data_call",
        bytes,
    )?;
    if !response.ok {
        let error = response.error.unwrap_or_else(|| {
            clevis_rpc::RpcError::new("CONTROL_ERROR", "vkernel.data_call failed")
        });
        return Err(format!("{}: {}", error.code, error.message));
    }
    println!("{}", String::from_utf8_lossy(&response.payload));
    Ok(())
}
