use crate::*;

pub(crate) fn apply(args: &[String]) -> Result<(), String> {
    let mut file: Option<PathBuf> = None;
    let mut socket = default_control_socket();
    let mut dry_run = false;
    let mut prune = false;
    let mut namespace: Option<String> = None;
    let mut vkernel: Option<String> = None;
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
            "--vkernel" => {
                index += 1;
                vkernel = Some(args.get(index).ok_or("--vkernel requires an id")?.clone());
            }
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
        "vkernel": vkernel,
        "prune": prune,
        "dryRun": dry_run
    }))
    .map_err(|e| e.to_string())?;
    let response = control_request(&socket, "/system/host/apply", "apply", payload)?;
    print_response(response)
}

pub(crate) fn audit(args: &[String]) -> Result<(), String> {
    let mut socket = default_control_socket();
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

pub(crate) fn config(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("config requires get|set|reload".into());
    }
    match args[0].as_str() {
        "get" => {
            if args.len() < 2 {
                return Err("config get requires <plugin-id>".into());
            }
            let plugin_id = args[1].clone();
            let mut socket = default_control_socket();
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
            let mut socket = default_control_socket();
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
            let mut socket = default_control_socket();
            scan_socket(&args[1..], &mut socket)?;
            let response = control_raw(&socket, "config.reload", &json!({}))?;
            println!("{response}");
            Ok(())
        }
        other => Err(format!("unknown config command: {other}")),
    }
}

pub(crate) fn call(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("call requires <service> <method>".into());
    }
    let service = args[0].clone();
    let method = args[1].clone();
    let mut socket = default_control_socket();
    let mut payload_text: Option<String> = None;
    let mut payload_hex: Option<String> = None;
    let mut caller = "cli".to_string();
    let mut vkernel: Option<String> = None;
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
            "--hex" | "--payload-hex" => {
                index += 1;
                payload_hex = Some(args.get(index).ok_or("--hex requires a value")?.clone());
            }
            "--as" => {
                index += 1;
                caller = args.get(index).ok_or("--as requires a value")?.clone();
            }
            "--vkernel" | "--instance" => {
                index += 1;
                vkernel = Some(args.get(index).ok_or("--vkernel requires an id")?.clone());
            }
            other => return Err(format!("unknown option: {other}")),
        }
        index += 1;
    }
    if vkernel.is_none() {
        vkernel = env::var("CLEVIS_VKERNEL")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
    }
    let mut payload = json!({"service": service, "method": method, "caller": caller});
    if let Some(text) = payload_text {
        payload["payload"] = json!(text);
    }
    if let Some(hex) = payload_hex {
        payload["payload_hex"] = json!(hex);
    }
    let response = if let Some(vkernel) = vkernel {
        let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        let response = control_request_v2(
            &socket,
            Some(&vkernel),
            "/system/host/control",
            "call",
            bytes,
        )?;
        if !response.ok {
            return Err(response
                .error
                .map(|error| format!("{}: {}", error.code, error.message))
                .unwrap_or_else(|| "call failed".into()));
        }
        String::from_utf8_lossy(&response.payload).into_owned()
    } else {
        control_raw(&socket, "call", &payload)?
    };
    println!("{response}");
    Ok(())
}

pub(crate) fn migrate(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) != Some("status") {
        return Err("migrate requires status".into());
    }
    let mut socket = default_control_socket();
    scan_socket(&args[1..], &mut socket)?;
    let response = control_raw(&socket, "migrate.status", &json!({}))?;
    println!("{response}");
    Ok(())
}

pub(crate) fn build_cmd(args: &[String]) -> Result<(), String> {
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

pub(crate) fn install_cmd(args: &[String], update: bool) -> Result<(), String> {
    let mut source: Option<String> = None;
    let mut socket = default_control_socket();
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

pub(crate) fn backend(args: &[String]) -> Result<(), String> {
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
        let mut socket = default_control_socket();
        scan_socket(&args[1..], &mut socket)?;
        let response = control_raw(&socket, "backend.list", &json!({}))?;
        println!("{response}");
        return Ok(());
    }
    Err(format!("unknown backend command: {}", args[0]))
}

pub(crate) fn trust(args: &[String]) -> Result<(), String> {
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
            let mut socket = default_control_socket();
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

pub(crate) fn tui_command(args: &[String]) -> Result<(), String> {
    let mut socket = default_control_socket();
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
