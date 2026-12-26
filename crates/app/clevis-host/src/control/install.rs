use crate::adapter::PluginRecord;
use crate::system::{
    build_plugin_spec, find_single_library, is_system_manifest, path_for_record, path_records,
    HostSystem,
};
use clevis_core::inspect_library;
use clevis_manifest::Manifest;
use clevis_rpc::ReloadRequest;
use clevis_trust::{artifact_hash_hex, verify_library};
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const RESERVED_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb", "plugin-bridge"];

#[derive(Debug, Deserialize)]
pub(super) struct InstallPayload {
    pub source: String,
}

pub(super) fn install(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
    require_existing: bool,
) -> Result<Vec<u8>, String> {
    let request: InstallPayload = if payload.is_empty() {
        return Err("install requires a source package directory".into());
    } else {
        serde_json::from_slice(payload).map_err(|e| format!("parse install request: {e}"))?
    };
    let source = PathBuf::from(&request.source);
    if !source.is_dir() {
        return Err(format!("package directory not found: {}", source.display()));
    }
    let manifest_path = source.join("plugin.clevis");
    let manifest = Manifest::load(&manifest_path)
        .map_err(|e| format!("load {}: {e}", manifest_path.display()))?;
    let plugin_id = manifest.plugin.id.clone();
    if RESERVED_IDS.contains(&plugin_id.as_str()) || is_system_manifest(&manifest) {
        return Err(format!(
            "system plugin {plugin_id} cannot be installed by CLI"
        ));
    }
    let existing = system.plugins.get(&plugin_id).cloned();
    if require_existing && existing.is_none() {
        return Err(format!(
            "plugin {plugin_id} is not installed; use install first"
        ));
    }
    if existing
        .as_ref()
        .map(|record| record.trust_class == "system")
        .unwrap_or(false)
    {
        return Err(format!(
            "system plugin {plugin_id} cannot be installed or updated by ordinary CLI"
        ));
    }
    let library = find_single_library(&source)?;
    verify_library(
        &library,
        &manifest,
        &system.trust_store,
        system.config.trust_policy,
        false,
    )
    .map_err(|e| format!("trust check {plugin_id}: {e}"))?;
    let artifact_hash =
        artifact_hash_hex(&library).map_err(|e| format!("hash {}: {e}", library.display()))?;
    let library_name = library
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("package library has no filename")?
        .to_string();

    // Validate descriptor against manifest before copying into the immutable store.
    let spec_preview = build_plugin_spec(
        &manifest,
        manifest.plugin.mount.as_deref(),
        existing.as_ref().map(|record| record.state_schema.max(1)),
        system.config.default_concurrency,
        false,
    );
    inspect_library(&library, Some(&spec_preview))
        .map_err(|e| format!("validate artifact {plugin_id}: {e}"))?;

    let short_hash: String = artifact_hash.chars().take(12).collect();
    let package_dir = system
        .config
        .plugin_dir
        .join(".clevis-packages")
        .join(&plugin_id)
        .join(format!("{}-{short_hash}", manifest.plugin.version));
    let stored_library = package_dir.join(&library_name);
    let stored_manifest = package_dir.join("plugin.clevis");
    if !package_dir.exists() {
        copy_package(&source, &package_dir, &manifest, &library, &library_name)?;
    } else if !stored_library.is_file() || !stored_manifest.is_file() {
        return Err(format!(
            "immutable package directory {} is incomplete",
            package_dir.display()
        ));
    }

    let old_schema = existing.as_ref().map(|record| record.state_schema.max(1));
    let mount = match &existing {
        Some(record) if record.mount != record.declared_mount => record.mount.clone(),
        _ => manifest.plugin.mount.clone(),
    };
    let record = PluginRecord {
        plugin_id: plugin_id.clone(),
        version: manifest.plugin.version.clone(),
        mount,
        manifest_path: path_for_record(&system.config.plugin_dir, &stored_manifest),
        library_path: path_for_record(&system.config.plugin_dir, &stored_library),
        enabled: existing
            .as_ref()
            .map(|record| record.enabled)
            .unwrap_or(true),
        auto_load: existing
            .as_ref()
            .map(|record| record.auto_load)
            .unwrap_or(true),
        artifact_hash,
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency as u32,
        declared_mount: manifest.plugin.mount.clone(),
        trust_class: "ordinary".into(),
    };
    let loaded = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .iter()
        .any(|generation| generation.plugin_id == plugin_id);
    let mut report = None;
    if record.enabled && record.auto_load {
        let spec = build_plugin_spec(
            &manifest,
            record.mount.as_deref(),
            old_schema,
            system.config.default_concurrency,
            false,
        );
        if loaded {
            let request = ReloadRequest {
                plugin_id: plugin_id.clone(),
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                imports: Some(spec.imports.clone()),
                interfaces: spec.interfaces.clone(),
                library_path: stored_library.to_string_lossy().into_owned(),
                config: Vec::new(),
                version: manifest.plugin.version.clone(),
                declared_mount: manifest.plugin.mount.clone(),
                mount: spec.mount.clone(),
                interface_hash: manifest.interface_hash(),
                state_schema: manifest.plugin.state_schema,
                priority: record.priority,
                concurrency: record.concurrency.max(1) as usize,
                system: false,
                backend: manifest.plugin.backend.clone(),
            };
            let result = system
                .runtime
                .reload_plugin(request)
                .map_err(|e| format!("reload installed plugin {plugin_id}: {e}"))?;
            report = Some(result);
        } else {
            system
                .runtime
                .load_plugin(&stored_library, spec, &[])
                .map_err(|e| format!("load installed plugin {plugin_id}: {e}"))?;
        }
    } else if loaded {
        let _ = system.runtime.unload_plugin(&plugin_id, false);
    }

    let interface_hash = format!("{:016x}", manifest.interface_hash());
    let paths = path_records(&plugin_id, record.mount.as_deref(), &manifest);
    system
        .control
        .put_plugin(&record)
        .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
    system
        .control
        .replace_paths(&plugin_id, &paths)
        .map_err(|e| format!("persist paths for {plugin_id}: {e}"))?;
    system.plugins.insert(plugin_id.clone(), record.clone());
    system.manifests.insert(plugin_id.clone(), manifest);
    system.recompute_inherited_permissions();
    system.sync_plugin_mounts();
    let reason = if require_existing {
        "update"
    } else {
        "install"
    };
    system.write_snapshot(reason)?;
    system.audit(
        actor,
        reason,
        &plugin_id,
        "ok",
        &format!(
            "version={} package={}",
            record.version,
            package_dir.display()
        ),
    );
    Ok(serde_json::to_vec(&json!({
        "plugin_id": plugin_id,
        "version": record.version,
        "artifact_hash": record.artifact_hash,
        "interface_hash": interface_hash,
        "package_dir": package_dir.to_string_lossy(),
        "updated": existing.is_some(),
        "enabled": record.enabled,
        "reload": report
    }))
    .map_err(|e| e.to_string())?)
}

fn copy_package(
    source: &Path,
    destination: &Path,
    _manifest: &Manifest,
    library: &Path,
    library_name: &str,
) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = destination
        .parent()
        .unwrap_or(destination)
        .join(format!(".install-{}-{nonce}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(&temp).map_err(|e| e.to_string())?;
    let outcome = (|| -> Result<(), String> {
        fs::copy(source.join("plugin.clevis"), temp.join("plugin.clevis"))
            .map_err(|e| e.to_string())?;
        fs::copy(library, temp.join(library_name)).map_err(|e| e.to_string())?;
        for sig in [
            clevis_trust::signature_path(library),
            source.join(format!("{library_name}.sig")),
        ] {
            if sig.is_file() {
                fs::copy(&sig, temp.join(format!("{library_name}.sig")))
                    .map_err(|e| e.to_string())?;
                break;
            }
        }
        if source.join("artifact.json").is_file() {
            fs::copy(source.join("artifact.json"), temp.join("artifact.json"))
                .map_err(|e| e.to_string())?;
        }
        fs::rename(&temp, destination).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_dir_all(&temp);
    }
    outcome
}
