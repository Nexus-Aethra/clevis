use super::*;

pub(crate) fn build_plugin_spec(
    manifest: &Manifest,
    mount_override: Option<&str>,
    old_state_schema: Option<u32>,
    default_concurrency: usize,
    system: bool,
) -> PluginSpec {
    let effective = manifest.effective_services(mount_override);
    let services: Vec<String> = effective
        .iter()
        .map(|service| service.effective_path.clone())
        .collect();
    let logical_services: Vec<String> = effective
        .iter()
        .map(|service| service.logical_path.clone())
        .collect();
    let mount = mount_override
        .map(str::to_string)
        .or_else(|| manifest.plugin.mount.clone());
    let concurrency = if system {
        manifest.plugin.concurrency
    } else {
        manifest.plugin.concurrency.max(default_concurrency)
    };
    PluginSpec {
        id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        services,
        logical_services,
        imports: manifest
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect(),
        interfaces: clevis_rpc::interface_catalog(manifest, mount_override),
        declared_mount: manifest.plugin.mount.clone(),
        mount,
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency,
        system,
        layer: manifest.plugin.layer,
        backend: manifest.plugin.backend.clone(),
        reloadable: manifest.plugin.id != "nexusdb",
        persist_config: !system,
        migrate_from_schema: old_state_schema.filter(|old| *old != manifest.plugin.state_schema),
    }
}

pub(crate) fn is_system_manifest(manifest: &Manifest) -> bool {
    manifest
        .plugin
        .mount
        .as_deref()
        .and_then(normalize_path)
        .map(|mount| {
            mount == "/system"
                || mount.starts_with("/system/")
                || mount == "/common"
                || mount.starts_with("/common/")
        })
        .unwrap_or(false)
}

pub(super) fn load_trust_store(config: &HostConfig) -> Result<TrustStore, String> {
    let Some(path) = &config.trusted_keys else {
        return Ok(TrustStore::default());
    };
    if !path.exists() {
        return Err(format!("trusted_keys path not found: {}", path.display()));
    }
    TrustStore::load_path(path).map_err(|e| format!("load trusted_keys {}: {e}", path.display()))
}

pub(super) fn compute_paths(
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
) -> Result<Vec<PathRecord>, String> {
    let mut chosen: BTreeMap<String, (PathRecord, u32)> = BTreeMap::new();
    let mut ids: Vec<String> = plugins.keys().cloned().collect();
    ids.sort();
    for plugin_id in ids {
        let record = &plugins[&plugin_id];
        let manifest = match manifests.get(&plugin_id) {
            Some(manifest) => manifest,
            None => continue,
        };
        for path in path_records(&plugin_id, record.mount.as_deref(), manifest) {
            if let Some((existing, priority)) = chosen.get(&path.path) {
                if existing.plugin_id != path.plugin_id {
                    if *priority == record.priority {
                        return Err(format!(
                            "path conflict: {} owned by {} and {} with equal priority {}",
                            path.path, existing.plugin_id, path.plugin_id, record.priority
                        ));
                    }
                    if record.priority < *priority {
                        continue;
                    }
                }
            }
            chosen.insert(path.path.clone(), (path, record.priority));
        }
    }
    Ok(chosen.into_values().map(|(path, _)| path).collect())
}

pub(super) fn dependency_order(
    enabled: &HashSet<String>,
    _plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
    preloaded: &HashSet<String>,
) -> Result<clevis_rpc::DependencyResolution, String> {
    // Authoritative dependency resolution shared with the control snapshot:
    // required missing/version/conflict issues block only the affected plugin
    // and its dependents instead of aborting host startup.
    Ok(clevis_rpc::resolve_dependencies(
        manifests, enabled, preloaded,
    ))
}

pub fn bootstrap_permissions() -> PermissionStore {
    let mut permissions = PermissionStore::default();
    // The authenticated control-plane renderer reads and drives also-busy UI
    // bridge state as the trusted `cli` identity; bridge role checks keep it
    // out of contributor-only operations.
    permissions.grant("cli", "/ui/bridge");
    permissions.grant("cli", "/ui/render");
    permissions.grant("cli", "/common/initial");
    permissions.grant("cli", "/common/registry");
    permissions.grant("host", "/common/registry");
    permissions.grant("cli", "/common/storage");
    permissions.grant("host", "/common/storage");
    permissions.grant("cli", "/system/plugin-bridge/control");
    permissions.grant("host", "/system/plugin-bridge/control");
    permissions.grant("storage", "/system/nexusdb/record");
    permissions.grant("registry", "/common/storage");
    for service in [
        "/system/nexusdb/host",
        "/system/nexusdb/control",
        "/system/nexusdb/record",
        "/system/nexusdb/kv",
        "/system/nexusdb/admin",
    ] {
        permissions.grant("host", service);
    }
    for caller in ["cli", "cli-control"] {
        for service in [
            "/system/cli/grant",
            "/system/cli/revoke",
            "/system/cli/reload",
            "/system/cli/status",
            "/system/cli/snapshot",
        ] {
            permissions.grant(caller, service);
        }
    }
    permissions
}
