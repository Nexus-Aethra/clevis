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
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
    preloaded: &HashSet<String>,
) -> Result<(Vec<String>, Vec<String>), String> {
    // logical interface path -> providers (plugin_id, version, priority)
    let mut providers: HashMap<String, Vec<(String, u32, u32)>> = HashMap::new();
    let available: Vec<&String> = enabled
        .iter()
        .chain(
            preloaded
                .iter()
                .filter(|plugin_id| !enabled.contains(*plugin_id)),
        )
        .collect();
    for plugin_id in available {
        if let Some(manifest) = manifests.get(plugin_id) {
            for provide in &manifest.provides {
                providers.entry(provide.path.clone()).or_default().push((
                    plugin_id.clone(),
                    provide.version,
                    manifest.plugin.priority,
                ));
            }
        }
    }
    for entries in providers.values_mut() {
        entries.sort_by(|left, right| right.2.cmp(&left.2).then_with(|| left.0.cmp(&right.0)));
    }
    let mut deps: HashMap<String, Vec<String>> = HashMap::new();
    let mut pending: HashSet<String> = HashSet::new();
    for plugin_id in enabled {
        let Some(manifest) = manifests.get(plugin_id) else {
            continue;
        };
        let mut plugin_deps = Vec::new();
        for import in &manifest.imports {
            let candidates = providers.get(&import.path);
            let Some(entries) = candidates else {
                if !import.optional {
                    pending.insert(plugin_id.clone());
                }
                continue;
            };
            if entries.is_empty() {
                if !import.optional {
                    pending.insert(plugin_id.clone());
                }
                continue;
            }
            let best_priority = entries[0].2;
            let best: Vec<&(String, u32, u32)> = entries
                .iter()
                .filter(|entry| entry.2 == best_priority)
                .collect();
            if best.len() > 1 {
                return Err(format!(
                    "provider conflict for {}: multiple providers with priority {}",
                    import.path, best_priority
                ));
            }
            let (provider_id, version, _) = &entries[0];
            if *version != import.version {
                if import.optional {
                    continue;
                }
                return Err(format!(
                    "plugin {plugin_id} imports {} v{} but provider {provider_id} provides v{version}",
                    import.path, import.version
                ));
            }
            if provider_id == plugin_id {
                return Err(format!(
                    "plugin {plugin_id} imports its own interface {}",
                    import.path
                ));
            }
            plugin_deps.push(provider_id.clone());
        }
        plugin_deps.sort();
        plugin_deps.dedup();
        deps.insert(plugin_id.clone(), plugin_deps);
    }

    // Propagate pending dependencies to dependents.
    loop {
        let mut changed = false;
        let snapshot: Vec<String> = pending.iter().cloned().collect();
        for plugin_id in enabled {
            if pending.contains(plugin_id) {
                continue;
            }
            if let Some(plugin_deps) = deps.get(plugin_id) {
                if plugin_deps.iter().any(|dep| snapshot.contains(dep)) {
                    pending.insert(plugin_id.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut order = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut visiting: HashSet<String> = HashSet::new();
    let mut sorted_enabled: Vec<String> = enabled
        .iter()
        .filter(|plugin_id| !pending.contains(*plugin_id))
        .cloned()
        .collect();
    sorted_enabled.sort_by(|left, right| {
        let rank = |id: &str| if id == "cli-control" { 0 } else { 1 };
        rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
    });
    for plugin_id in sorted_enabled {
        visit_dependency(
            &plugin_id,
            &deps,
            &pending,
            &mut visiting,
            &mut visited,
            &mut order,
        )?;
    }
    for plugin_id in &pending {
        let _ = plugins.get(plugin_id);
    }
    let mut pending_list: Vec<String> = pending.into_iter().collect();
    pending_list.sort();
    Ok((order, pending_list))
}

pub(super) fn visit_dependency(
    plugin_id: &str,
    deps: &HashMap<String, Vec<String>>,
    pending: &HashSet<String>,
    visiting: &mut HashSet<String>,
    visited: &mut HashSet<String>,
    order: &mut Vec<String>,
) -> Result<(), String> {
    if visited.contains(plugin_id) {
        return Ok(());
    }
    if !visiting.insert(plugin_id.to_string()) {
        // Service dependencies are resolved dynamically through the router, so
        // a cycle is allowed; break it deterministically instead of deadlocking.
        return Ok(());
    }
    if let Some(plugin_deps) = deps.get(plugin_id) {
        for dep in plugin_deps {
            if pending.contains(dep) || !deps.contains_key(dep) {
                continue;
            }
            visit_dependency(dep, deps, pending, visiting, visited, order)?;
        }
    }
    visiting.remove(plugin_id);
    visited.insert(plugin_id.to_string());
    order.push(plugin_id.to_string());
    Ok(())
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
    permissions.grant("cli", "/common/plugins-repo");
    permissions.grant("host", "/common/plugins-repo");
    permissions.grant("storage", "/system/nexusdb/record");
    permissions.grant("registry", "/common/storage");
    permissions.grant("plugins-repo", "/common/storage");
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
