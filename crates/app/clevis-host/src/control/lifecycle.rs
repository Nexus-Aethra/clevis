use super::*;

#[derive(Debug, Deserialize)]
struct ReloadPayload {
    #[serde(default)]
    plugin_id: Option<String>,
    #[serde(default)]
    library_path: Option<String>,
    #[serde(default)]
    manifest_path: Option<String>,
    #[serde(default)]
    reload_all: bool,
}

pub(crate) fn reload(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: ReloadPayload = parse_payload(payload)?;
    if request.reload_all {
        let mut ids: Vec<String> = system.plugins.keys().cloned().collect();
        ids.sort();
        let loaded_ids: Vec<String> = system
            .runtime
            .status()
            .map_err(|e| e.to_string())?
            .current
            .into_iter()
            .map(|generation| generation.plugin_id)
            .collect();
        let mut reports = Vec::new();
        for plugin_id in ids {
            let Some(record) = system.plugins.get(&plugin_id) else {
                continue;
            };
            if !record.enabled || !loaded_ids.contains(&plugin_id) {
                continue;
            }
            if record.trust_class == TRUST_SYSTEM {
                continue;
            }
            if let Some(manifest) = system.manifests.get(&plugin_id) {
                if is_system_manifest(manifest) {
                    continue;
                }
            }
            match reload_plugin_record(system, &plugin_id, None, None, None, actor, "reload") {
                Ok(report) => {
                    reports.push(json!({"plugin_id": plugin_id, "ok": true, "report": report}))
                }
                Err(error) => {
                    reports.push(json!({"plugin_id": plugin_id, "ok": false, "error": error}))
                }
            }
        }
        return to_json(&json!({"reloaded": reports}));
    }
    let plugin_id = request
        .plugin_id
        .ok_or("plugin.reload requires plugin_id or reload_all")?;
    let report = reload_plugin_record(
        system,
        &plugin_id,
        request.library_path.as_deref(),
        request.manifest_path.as_deref(),
        None,
        actor,
        "reload",
    )?;
    to_json(&report)
}

pub(crate) fn reload_plugin_record(
    system: &mut HostSystem,
    plugin_id: &str,
    library_override: Option<&str>,
    manifest_override: Option<&str>,
    config_override: Option<Vec<u8>>,
    actor: &str,
    reason: &str,
) -> Result<ReloadReport, String> {
    let old_record = system
        .plugins
        .get(plugin_id)
        .cloned()
        .ok_or_else(|| format!("plugin not found: {plugin_id}"))?;
    if RESERVED_IDS.contains(&plugin_id) {
        return Err(format!(
            "system plugin {plugin_id} cannot be reloaded online"
        ));
    }
    let manifest_abs = match manifest_override {
        Some(path) => {
            let candidate = std::path::PathBuf::from(path);
            if candidate.is_absolute() || candidate.exists() {
                candidate
            } else {
                system.config.plugin_dir.join(candidate)
            }
        }
        None => {
            crate::system::resolve_plugin_path(&system.config.plugin_dir, &old_record.manifest_path)
        }
    };
    let manifest = Manifest::load(&manifest_abs)
        .map_err(|e| format!("load {}: {e}", manifest_abs.display()))?;
    if manifest.plugin.id != plugin_id {
        return Err(format!(
            "plugin_id {plugin_id} does not match manifest id {}",
            manifest.plugin.id
        ));
    }
    let system_plugin = old_record.trust_class == TRUST_SYSTEM;
    if !system_plugin && is_system_manifest(&manifest) {
        return Err(format!("plugin {plugin_id} has a system mount"));
    }
    let library_abs = match library_override {
        Some(path) => {
            let candidate = std::path::PathBuf::from(path);
            if candidate.is_absolute() || candidate.exists() {
                candidate
            } else {
                system.config.plugin_dir.join(candidate)
            }
        }
        None => {
            crate::system::resolve_plugin_path(&system.config.plugin_dir, &old_record.library_path)
        }
    };
    if !library_abs.is_file() {
        return Err(format!("library not found: {}", library_abs.display()));
    }
    let trust_report = verify_library(
        &library_abs,
        &manifest,
        &system.trust_store,
        system.config.trust_policy,
        system_plugin,
    )
    .map_err(|e| format!("trust check {plugin_id}: {e}"))?;
    if system_plugin
        && !is_host_managed_plugin_path(&system.config.plugin_dir, &library_abs)
        && !(trust_report.signed && trust_report.verified)
    {
        return Err(format!(
            "system plugin {plugin_id} requires a verified signature outside the host-managed system directory"
        ));
    }
    let mount_override = if old_record.mount != old_record.declared_mount {
        old_record
            .mount
            .clone()
            .or_else(|| manifest.plugin.mount.clone())
    } else {
        manifest.plugin.mount.clone()
    };
    let spec = build_plugin_spec(
        &manifest,
        mount_override.as_deref(),
        Some(old_record.state_schema),
        system.config.default_concurrency,
        system_plugin,
    );
    let reload_request = ReloadRequest {
        plugin_id: plugin_id.to_string(),
        services: spec.services.clone(),
        logical_services: spec.logical_services.clone(),
        imports: Some(spec.imports.clone()),
        interfaces: spec.interfaces.clone(),
        library_path: library_abs.to_string_lossy().into_owned(),
        config: config_override.clone().unwrap_or_default(),
        version: manifest.plugin.version.clone(),
        declared_mount: manifest.plugin.mount.clone(),
        mount: spec.mount.clone(),
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: spec.concurrency,
        system: system_plugin,
        backend: manifest.plugin.backend.clone(),
    };
    let report = match system.runtime.reload_plugin(reload_request) {
        Ok(report) => report,
        Err(error) => {
            system.audit(actor, reason, plugin_id, "error", &error.to_string());
            return Err(format!("reload plugin {plugin_id}: {error}"));
        }
    };
    let mut record = old_record;
    record.version = manifest.plugin.version.clone();
    record.manifest_path = crate::system::path_for_record(&system.config.plugin_dir, &manifest_abs);
    record.library_path = crate::system::path_for_record(&system.config.plugin_dir, &library_abs);
    record.enabled = true;
    record.artifact_hash = artifact_hash_hex(&library_abs).map_err(|e| e.to_string())?;
    record.state_schema = manifest.plugin.state_schema;
    record.priority = manifest.plugin.priority;
    record.concurrency = manifest.plugin.concurrency as u32;
    record.declared_mount = manifest.plugin.mount.clone();
    record.mount = spec.mount.clone();
    let paths = crate::system::path_records(plugin_id, record.mount.as_deref(), &manifest);
    system
        .control
        .put_plugin(&record)
        .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
    system
        .control
        .replace_paths(plugin_id, &paths)
        .map_err(|e| format!("persist paths for {plugin_id}: {e}"))?;
    system.plugins.insert(plugin_id.to_string(), record);
    system.manifests.insert(plugin_id.to_string(), manifest);
    system.recompute_inherited_permissions();
    system.sync_plugin_mounts();
    system.write_snapshot(reason)?;
    system.audit(
        actor,
        reason,
        plugin_id,
        "ok",
        &format!(
            "old={} new={} services={}",
            report.old_generation,
            report.new_generation,
            report.services.len()
        ),
    );
    Ok(report)
}

#[derive(Debug, Deserialize)]
struct RollbackPayload {
    plugin_id: String,
}

#[derive(Debug, Deserialize)]
struct EnablePayload {
    plugin_id: String,
    #[serde(default)]
    force: bool,
}

pub(crate) fn rollback(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: RollbackPayload = parse_payload(payload)?;
    let plugin_id = request.plugin_id;
    if RESERVED_IDS.contains(&plugin_id.as_str()) {
        return Err(format!(
            "system plugin {plugin_id} cannot be rolled back online"
        ));
    }
    if system
        .plugins
        .get(&plugin_id)
        .map(|record| record.trust_class == TRUST_SYSTEM)
        .unwrap_or(false)
    {
        return Err(format!(
            "system plugin {plugin_id} cannot be rolled back online"
        ));
    }
    if let Err(error) = system.runtime.rollback_plugin(&plugin_id) {
        system.audit(actor, "rollback", &plugin_id, "error", &error.to_string());
        return Err(format!("rollback plugin {plugin_id}: {error}"));
    }
    let status = system.runtime.status().map_err(|e| e.to_string())?;
    let current = status
        .current
        .into_iter()
        .find(|generation| generation.plugin_id == plugin_id);
    if let (Some(generation), Some(record)) = (&current, system.plugins.get_mut(&plugin_id)) {
        record.version = generation.version.clone();
        record.artifact_hash = generation.artifact_hash.clone();
        record.state_schema = generation.state_schema;
        record.mount = generation.mount.clone();
        record.priority = generation.priority;
    }
    if let Some(generation) = &current {
        let paths = paths_from_generation(
            &plugin_id,
            generation.mount.as_deref(),
            &generation.services,
        );
        system
            .control
            .replace_paths(&plugin_id, &paths)
            .map_err(|e| format!("persist paths for {plugin_id}: {e}"))?;
        if let Some(record) = system.plugins.get(&plugin_id) {
            system
                .control
                .put_plugin(record)
                .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
        }
    }
    system.recompute_inherited_permissions();
    system.sync_plugin_mounts();
    system.write_snapshot("rollback")?;
    system.audit(
        actor,
        "rollback",
        &plugin_id,
        "ok",
        &current
            .as_ref()
            .map(|generation| format!("generation={}", generation.id))
            .unwrap_or_default(),
    );
    to_json(&json!({"plugin_id": plugin_id, "current": current}))
}

pub(crate) fn paths_from_generation(
    plugin_id: &str,
    mount: Option<&str>,
    services: &[String],
) -> Vec<PathRecord> {
    let mut paths = Vec::new();
    if let Some(mount) = mount {
        paths.push(PathRecord {
            path: mount.to_string(),
            plugin_id: plugin_id.to_string(),
            kind: "mount".into(),
            version: 0,
        });
    }
    for service in services {
        if paths.iter().any(|path: &PathRecord| path.path == *service) {
            if let Some(existing) = paths.iter_mut().find(|path| path.path == *service) {
                existing.kind = "mount+service".into();
            }
        } else {
            paths.push(PathRecord {
                path: service.clone(),
                plugin_id: plugin_id.to_string(),
                kind: "service".into(),
                version: 0,
            });
        }
    }
    paths.sort_by(|left, right| left.path.cmp(&right.path));
    paths
}

pub(crate) fn set_enabled(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
    enable: bool,
    action: &str,
) -> Result<Vec<u8>, String> {
    let request: EnablePayload = parse_payload(payload)?;
    let plugin_id = request.plugin_id.clone();
    if RESERVED_IDS.contains(&plugin_id.as_str()) {
        return Err(format!(
            "system plugin {plugin_id} cannot be {action}d online"
        ));
    }
    let previous_enabled = system
        .plugins
        .get(&plugin_id)
        .ok_or_else(|| format!("plugin not found: {plugin_id}"))?
        .enabled;
    // Write the shared repository enable list before mutating runtime/control
    // state so a persistence failure leaves the plugin untouched.
    if let Err(error) =
        crate::system::record_enabled_override(&system.config.plugin_dir, &plugin_id, enable)
    {
        let message = format!("persist repository enable intent: {error}");
        system.audit(actor, action, &plugin_id, "error", &message);
        return Err(message);
    }
    let result = apply_set_enabled(system, actor, payload, enable, action);
    if let Err(error) = &result {
        if let Err(rollback) = crate::system::record_enabled_override(
            &system.config.plugin_dir,
            &plugin_id,
            previous_enabled,
        ) {
            system.audit(
                actor,
                action,
                &plugin_id,
                "error",
                &format!("{error}; rollback repository enable intent failed: {rollback}"),
            );
        }
    }
    result
}

fn apply_set_enabled(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
    enable: bool,
    action: &str,
) -> Result<Vec<u8>, String> {
    let request: EnablePayload = parse_payload(payload)?;
    let plugin_id = request.plugin_id;
    if RESERVED_IDS.contains(&plugin_id.as_str()) {
        return Err(format!(
            "system plugin {plugin_id} cannot be {action}d online"
        ));
    }
    let record = system
        .plugins
        .get(&plugin_id)
        .cloned()
        .ok_or_else(|| format!("plugin not found: {plugin_id}"))?;
    if enable {
        let already_loaded = system
            .runtime
            .status()
            .map_err(|e| e.to_string())?
            .current
            .iter()
            .any(|generation| generation.plugin_id == plugin_id);
        if !already_loaded {
            let manifest_abs = crate::system::resolve_plugin_path(
                &system.config.plugin_dir,
                &record.manifest_path,
            );
            let manifest = Manifest::load(&manifest_abs)
                .map_err(|e| format!("load {}: {e}", manifest_abs.display()))?;
            if manifest.plugin.id != plugin_id {
                return Err(format!(
                    "plugin_id {plugin_id} does not match manifest id {}",
                    manifest.plugin.id
                ));
            }
            if record.trust_class != TRUST_SYSTEM && is_system_manifest(&manifest) {
                return Err(format!(
                    "plugin {plugin_id} has a system mount; explicit admission is required"
                ));
            }
            let library_abs =
                crate::system::resolve_plugin_path(&system.config.plugin_dir, &record.library_path);
            let system_plugin = record.trust_class == TRUST_SYSTEM;
            let trust_report = verify_library(
                &library_abs,
                &manifest,
                &system.trust_store,
                system.config.trust_policy,
                system_plugin,
            )
            .map_err(|e| format!("trust check {plugin_id}: {e}"))?;
            if system_plugin
                && !is_host_managed_plugin_path(&system.config.plugin_dir, &library_abs)
                && !(trust_report.signed && trust_report.verified)
            {
                return Err(format!(
                    "system plugin {plugin_id} requires a verified signature outside the host-managed system directory"
                ));
            }
            let mount_override = if record.mount != record.declared_mount {
                record
                    .mount
                    .clone()
                    .or_else(|| manifest.plugin.mount.clone())
            } else {
                manifest.plugin.mount.clone()
            };
            let spec = build_plugin_spec(
                &manifest,
                mount_override.as_deref(),
                Some(record.state_schema.max(1)),
                system.config.default_concurrency,
                system_plugin,
            );
            if let Err(error) = system.runtime.load_plugin(&library_abs, spec.clone(), &[]) {
                system.audit(actor, action, &plugin_id, "error", &error.to_string());
                return Err(format!("enable plugin {plugin_id}: {error}"));
            }
            let mut updated = record.clone();
            updated.enabled = true;
            updated.version = manifest.plugin.version.clone();
            updated.artifact_hash = artifact_hash_hex(&library_abs).map_err(|e| e.to_string())?;
            updated.state_schema = manifest.plugin.state_schema;
            updated.priority = manifest.plugin.priority;
            updated.concurrency = manifest.plugin.concurrency as u32;
            updated.declared_mount = manifest.plugin.mount.clone();
            updated.mount = spec.mount.clone();
            let paths =
                crate::system::path_records(&plugin_id, updated.mount.as_deref(), &manifest);
            system
                .control
                .put_plugin(&updated)
                .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
            system
                .control
                .replace_paths(&plugin_id, &paths)
                .map_err(|e| format!("persist paths for {plugin_id}: {e}"))?;
            system.plugins.insert(plugin_id.clone(), updated);
            system.manifests.insert(plugin_id.clone(), manifest);
        } else {
            let mut updated = record.clone();
            updated.enabled = true;
            system
                .control
                .put_plugin(&updated)
                .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
            system.plugins.insert(plugin_id.clone(), updated);
        }
        system.recompute_inherited_permissions();
        system.sync_plugin_mounts();
        system.write_snapshot("enable")?;
        system.audit(actor, "enable", &plugin_id, "ok", "");
        return to_json(&json!({"plugin_id": plugin_id, "enabled": true, "status": "enabled"}));
    }

    let loaded = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .iter()
        .any(|generation| generation.plugin_id == plugin_id);
    let mut status = "already_unloaded".to_string();
    let mut active_calls = 0usize;
    if loaded {
        match system.runtime.unload_plugin(&plugin_id, request.force) {
            Ok(report) => {
                status = report.status;
                active_calls = report.active_calls;
            }
            Err(error) => {
                system.audit(actor, action, &plugin_id, "error", &error.to_string());
                return Err(format!("{action} plugin {plugin_id}: {error}"));
            }
        }
    }
    let mut updated = record;
    updated.enabled = false;
    system
        .control
        .put_plugin(&updated)
        .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
    system.plugins.insert(plugin_id.clone(), updated);
    system.write_snapshot(action)?;
    system.audit(
        actor,
        action,
        &plugin_id,
        "ok",
        &format!("status={status} active_calls={active_calls}"),
    );
    to_json(&json!({
        "plugin_id": plugin_id,
        "enabled": false,
        "status": status,
        "active_calls": active_calls
    }))
}
