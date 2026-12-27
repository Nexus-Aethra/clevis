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

#[derive(Debug)]
struct PluginTarget {
    dir: PathBuf,
    context: Option<String>,
}

fn plugin_targets(dir: &Path) -> Result<Vec<PluginTarget>, String> {
    let bundle_path = dir.join(clevis_manifest::BUNDLE_MANIFEST_FILE);
    if bundle_path.is_file() {
        let resolved = clevis_manifest::resolve_bundle(&bundle_path).map_err(|e| e.to_string())?;
        Ok(resolved
            .plugins
            .into_iter()
            .map(|plugin| PluginTarget {
                context: Some(format!(
                    "bundle {}: plugin {}",
                    bundle_path.display(),
                    plugin.path
                )),
                dir: plugin.dir,
            })
            .collect())
    } else {
        Ok(vec![PluginTarget {
            dir: dir.to_path_buf(),
            context: None,
        }])
    }
}

fn with_target_context(target: &PluginTarget, error: String) -> String {
    match &target.context {
        Some(context) => format!("{context}: {error}"),
        None => error,
    }
}

pub(crate) fn generate(dir: &Path) -> Result<(), String> {
    for target in plugin_targets(dir)? {
        generate_plugin(&target.dir).map_err(|e| with_target_context(&target, e))?;
    }
    Ok(())
}

fn generate_plugin(dir: &Path) -> Result<(), String> {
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
    for target in plugin_targets(dir)? {
        check_plugin(&target.dir).map_err(|e| with_target_context(&target, e))?;
    }
    Ok(())
}

fn check_plugin(dir: &Path) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> TempDir {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clevis-cli-bundle-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn write_plugin(root: &Path, rel: &str, id: &str, mount: &str) {
        let dir = root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("plugin.clevis"),
            format!(
                "plugin {id} 0.1.0\ndescription Test plugin {id}\nmount {mount}\nprovide {mount} 1 {{\n  description Test service {mount}\n  rpc ping(bytes) -> bytes\n}}\n"
            ),
        )
        .unwrap();
    }

    fn write_bundle(root: &Path, entries: &[&str]) {
        let mut text =
            String::from("bundle test-bundle 0.1.0\ndescription Test bundle\nplugins {\n");
        for entry in entries {
            text.push_str(&format!("  {entry}\n"));
        }
        text.push_str("}\n");
        fs::write(root.join("bundle.clevis"), text).unwrap();
    }

    #[test]
    fn rpc_bundle_targets_generate_and_check_plugins_in_manifest_order() {
        let temp = temp_dir("rpc");
        let root = &temp.0;
        write_plugin(root, "plugins/tools", "banana-tools", "/banana/tools");
        write_plugin(root, "plugins/context", "banana-context", "/banana/context");
        write_bundle(root, &["plugins/tools", "plugins/context"]);

        let targets = plugin_targets(root).unwrap();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].dir, root.join("plugins/tools"));
        assert_eq!(targets[1].dir, root.join("plugins/context"));
        assert!(targets[0]
            .context
            .as_deref()
            .unwrap()
            .contains("bundle.clevis"));
        assert!(targets[0]
            .context
            .as_deref()
            .unwrap()
            .contains("plugins/tools"));

        generate(root).unwrap();
        assert!(root
            .join("plugins/tools/src/generated/rpc/mod.rs")
            .is_file());
        assert!(root
            .join("plugins/context/src/generated/rpc/mod.rs")
            .is_file());
        check(root).unwrap();
    }

    #[test]
    fn sdk_list_and_cpp_generate_check_are_available() {
        sdk(&["list".to_string()]).unwrap();

        let temp = temp_dir("cpp-sdk");
        let dir = temp.0.join("plugins").join("registry-like");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("plugin.clevis"),
            r#"plugin registry-like 0.2.0
description C++ CLI test plugin

struct DeleteRequest {
  path: string
}

import /common/storage 1 {
  description Storage dependency
  rpc delete(DeleteRequest) -> bool
}

provide /common/registry 2 {
  description Registry service
  rpc remove(bytes) -> bool
}
"#,
        )
        .unwrap();

        let out = temp.0.join("sdk-cpp");
        let out_text = out.to_string_lossy().to_string();
        let dir_text = dir.to_string_lossy().to_string();
        sdk(&[
            "generate".to_string(),
            dir_text.clone(),
            "--lang".to_string(),
            "cpp".to_string(),
            "--mode".to_string(),
            "both".to_string(),
            "--out".to_string(),
            out_text.clone(),
        ])
        .unwrap();
        assert!(out.join("include/registry_like.hpp").is_file());
        assert!(out.join("src/registry_like.cpp").is_file());
        // The canonical HostApi v11 runtime header and generated dlopen entry
        // point are emitted for the C++ server/both surface.
        let runtime_path = out.join("include/clevis_plugin.hpp");
        let main_path = out.join("src/plugin_main.cpp");
        assert!(runtime_path.is_file());
        assert!(main_path.is_file());
        let runtime = fs::read_to_string(&runtime_path).unwrap();
        assert!(runtime.contains("static_assert(sizeof(HostApi) == 272"));
        let plugin_main = fs::read_to_string(&main_path).unwrap();
        assert!(plugin_main.contains("#include \"clevis_plugin.hpp\""));
        assert!(plugin_main.contains("CLEVIS_PLUGIN_ENTRY(GeneratedPlugin"));
        let manifest = fs::read_to_string(out.join("sdk.json")).unwrap();
        assert!(manifest.contains("\"language\": \"cpp\""), "{manifest}");
        assert!(
            manifest.contains("\"generator_id\": \"clevis/cpp\""),
            "{manifest}"
        );
        assert!(manifest.contains("\"mode\": \"both\""), "{manifest}");

        sdk(&[
            "check".to_string(),
            dir_text.clone(),
            "--lang".to_string(),
            "cpp".to_string(),
            "--mode".to_string(),
            "both".to_string(),
            "--out".to_string(),
            out_text.clone(),
        ])
        .unwrap();

        let error = sdk(&[
            "generate".to_string(),
            dir_text,
            "--lang".to_string(),
            "cobol".to_string(),
            "--out".to_string(),
            temp.0.join("sdk-bad").to_string_lossy().to_string(),
        ])
        .unwrap_err();
        assert!(error.contains("unsupported SDK language"), "{error}");
    }

    #[test]
    fn rpc_bundle_rejects_duplicate_plugin_ids_with_bundle_context() {
        let temp = temp_dir("duplicate");
        let root = &temp.0;
        write_plugin(root, "plugins/one", "duplicate-id", "/demo/one");
        write_plugin(root, "plugins/two", "duplicate-id", "/demo/two");
        write_bundle(root, &["plugins/one", "plugins/two"]);

        let error = plugin_targets(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(
            error.contains("duplicate plugin id duplicate-id"),
            "{error}"
        );
        assert!(error.contains("plugins/one"), "{error}");
        assert!(error.contains("plugins/two"), "{error}");
    }
}
