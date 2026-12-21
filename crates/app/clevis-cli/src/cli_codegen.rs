use crate::*;

pub(crate) fn rpc(args: &[String]) -> Result<(), String> {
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

pub(crate) fn generate(dir: &Path) -> Result<(), String> {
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

pub(crate) fn check(dir: &Path) -> Result<(), String> {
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

pub(crate) fn idl(args: &[String]) -> Result<(), String> {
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

pub(crate) fn sdk(args: &[String]) -> Result<(), String> {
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
