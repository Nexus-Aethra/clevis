use super::*;

#[derive(Debug, Deserialize)]
struct AdmitPayload {
    plugin_id: String,
    mount: String,
    #[serde(default)]
    library_path: Option<String>,
    #[serde(default)]
    manifest_path: Option<String>,
}

pub(crate) fn admit(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: AdmitPayload = parse_payload(payload)?;
    let plugin_id = request.plugin_id.clone();
    if RESERVED_IDS.contains(&plugin_id.as_str()) {
        return Err(format!(
            "system plugin {plugin_id} cannot be re-admitted online"
        ));
    }
    let old_record = system
        .plugins
        .get(&plugin_id)
        .cloned()
        .ok_or_else(|| format!("plugin not found: {plugin_id}"))?;
    let mount = canonical_grant_path(&request.mount)
        .ok_or_else(|| format!("invalid system mount: {}", request.mount))?;
    if !mount.starts_with("/system/") || mount == "/system" {
        return Err(format!(
            "plugin.admit requires a mount under /system/: {}",
            request.mount
        ));
    }
    let manifest_abs = resolve_override_path(
        system,
        request.manifest_path.as_deref(),
        &old_record.manifest_path,
    );
    let manifest = Manifest::load(&manifest_abs)
        .map_err(|e| format!("load {}: {e}", manifest_abs.display()))?;
    if manifest.plugin.id != plugin_id {
        return Err(format!(
            "plugin_id {plugin_id} does not match manifest id {}",
            manifest.plugin.id
        ));
    }
    let library_abs = resolve_override_path(
        system,
        request.library_path.as_deref(),
        &old_record.library_path,
    );
    if !library_abs.is_file() {
        return Err(format!("library not found: {}", library_abs.display()));
    }
    let report = verify_library(
        &library_abs,
        &manifest,
        &system.trust_store,
        system.config.trust_policy,
        true,
    )
    .map_err(|e| format!("system admission trust check {plugin_id}: {e}"))?;
    let host_system_source = is_host_managed_plugin_path(&system.config.plugin_dir, &library_abs);
    if !host_system_source && !(report.signed && report.verified) {
        return Err(format!(
            "system admission for {plugin_id} requires a verified signature"
        ));
    }
    let spec = build_plugin_spec(
        &manifest,
        Some(&mount),
        Some(old_record.state_schema.max(1)),
        system.config.default_concurrency,
        true,
    );
    if spec.services.is_empty()
        || spec
            .services
            .iter()
            .any(|service| service != &mount && !is_path_within(&mount, service))
    {
        return Err(format!(
            "plugin {plugin_id}: admitted services must remain under {mount}"
        ));
    }
    let was_loaded = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .iter()
        .any(|generation| generation.plugin_id == plugin_id);
    let reload_request = ReloadRequest {
        plugin_id: plugin_id.clone(),
        services: spec.services.clone(),
        logical_services: spec.logical_services.clone(),
        imports: Some(spec.imports.clone()),
        interfaces: spec.interfaces.clone(),
        library_path: library_abs.to_string_lossy().into_owned(),
        config: Vec::new(),
        version: manifest.plugin.version.clone(),
        declared_mount: manifest.plugin.mount.clone(),
        mount: Some(mount.clone()),
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: spec.concurrency,
        system: true,
        backend: manifest.plugin.backend.clone(),
    };
    if was_loaded {
        system
            .runtime
            .reload_plugin(reload_request)
            .map_err(|e| format!("admit plugin {plugin_id}: {e}"))?;
    } else {
        system
            .runtime
            .load_plugin(&library_abs, spec.clone(), &[])
            .map_err(|e| format!("admit plugin {plugin_id}: {e}"))?;
    }
    let artifact_hash = artifact_hash_hex(&library_abs).map_err(|e| e.to_string())?;
    let mut record = old_record.clone();
    record.version = manifest.plugin.version.clone();
    record.manifest_path = crate::system::path_for_record(&system.config.plugin_dir, &manifest_abs);
    record.library_path = crate::system::path_for_record(&system.config.plugin_dir, &library_abs);
    record.enabled = true;
    record.artifact_hash = artifact_hash.clone();
    record.state_schema = manifest.plugin.state_schema;
    record.priority = manifest.plugin.priority;
    record.concurrency = spec.concurrency as u32;
    record.declared_mount = manifest.plugin.mount.clone();
    record.mount = Some(mount.clone());
    record.trust_class = TRUST_SYSTEM.into();
    let paths = crate::system::path_records(&plugin_id, record.mount.as_deref(), &manifest);
    if let Err(error) = system.control.replace_paths(&plugin_id, &paths) {
        rollback_failed_admit(system, &old_record, &library_abs, &manifest, was_loaded);
        return Err(format!("persist paths for {plugin_id}: {error}"));
    }
    if let Err(error) = system.control.put_plugin(&record) {
        if let Some(old_manifest) = system.manifests.get(&plugin_id) {
            let old_paths =
                crate::system::path_records(&plugin_id, old_record.mount.as_deref(), old_manifest);
            let _ = system.control.replace_paths(&plugin_id, &old_paths);
        }
        rollback_failed_admit(system, &old_record, &library_abs, &manifest, was_loaded);
        return Err(format!("persist admitted plugin {plugin_id}: {error}"));
    }
    system.plugins.insert(plugin_id.clone(), record);
    system.manifests.insert(plugin_id.clone(), manifest);
    system.recompute_inherited_permissions();
    system.sync_plugin_mounts();
    system.write_snapshot("admit")?;
    system.audit(
        actor,
        "plugin.admit",
        &plugin_id,
        "ok",
        &format!("mount={mount} hash={artifact_hash}"),
    );
    to_json(&json!({
        "plugin_id": plugin_id,
        "trust_class": TRUST_SYSTEM,
        "mount": mount,
        "services": spec.services,
        "signed": report.signed,
        "verified": report.verified
    }))
}

pub(crate) fn resolve_override_path(
    system: &HostSystem,
    value: Option<&str>,
    fallback: &str,
) -> std::path::PathBuf {
    match value {
        Some(path) => {
            let candidate = std::path::PathBuf::from(path);
            if candidate.is_absolute() || candidate.exists() {
                candidate
            } else {
                system.config.plugin_dir.join(candidate)
            }
        }
        None => crate::system::resolve_plugin_path(&system.config.plugin_dir, fallback),
    }
}

pub(crate) fn rollback_failed_admit(
    system: &mut HostSystem,
    old_record: &crate::adapter::PluginRecord,
    library_abs: &std::path::Path,
    manifest: &Manifest,
    was_loaded: bool,
) {
    if was_loaded {
        if let Some(old_manifest_path) = system.manifest_path_for(&old_record.plugin_id) {
            if let Ok(old_manifest) = Manifest::load(&old_manifest_path) {
                let old_library = crate::system::resolve_plugin_path(
                    &system.config.plugin_dir,
                    &old_record.library_path,
                );
                let system_plugin = old_record.trust_class == TRUST_SYSTEM;
                let spec = build_plugin_spec(
                    &old_manifest,
                    old_record.mount.as_deref(),
                    None,
                    system.config.default_concurrency,
                    system_plugin,
                );
                let _ = system.runtime.reload_plugin(ReloadRequest {
                    plugin_id: old_record.plugin_id.clone(),
                    services: spec.services.clone(),
                    logical_services: spec.logical_services.clone(),
                    imports: Some(spec.imports.clone()),
                    interfaces: spec.interfaces.clone(),
                    library_path: old_library.to_string_lossy().into_owned(),
                    config: Vec::new(),
                    version: old_manifest.plugin.version.clone(),
                    declared_mount: old_manifest.plugin.mount.clone(),
                    mount: old_record.mount.clone(),
                    interface_hash: old_manifest.interface_hash(),
                    state_schema: old_record.state_schema,
                    priority: old_record.priority,
                    concurrency: old_record.concurrency as usize,
                    system: system_plugin,
                    backend: old_manifest.plugin.backend.clone(),
                });
            }
        }
    } else {
        let _ = system.runtime.unload_plugin(&old_record.plugin_id, true);
    }
    let _ = (library_abs, manifest);
}
