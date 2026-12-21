use super::*;

pub(crate) fn build_plugin_change(
    system: &HostSystem,
    desired_plugins: &HashMap<String, PluginRecord>,
    desired_manifests: &HashMap<String, Manifest>,
    name: &str,
    spec: &PluginSpecYaml,
) -> Result<PluginChange, String> {
    if name.trim().is_empty() {
        return Err("plugin metadata.name is empty".into());
    }
    let existing = desired_plugins.get(name).cloned();
    let manifest_path = if let Some(raw) = &spec.manifest {
        resolve_plugin_path(&system.config.plugin_dir, raw)
    } else if let Some(existing) = &existing {
        resolve_plugin_path(&system.config.plugin_dir, &existing.manifest_path)
    } else {
        return Err(format!(
            "plugin {name}: spec.manifest is required for a new plugin"
        ));
    };
    let manifest = Manifest::load(&manifest_path)
        .map_err(|e| format!("plugin {name}: load {}: {e}", manifest_path.display()))?;
    if manifest.plugin.id != name {
        return Err(format!(
            "plugin {name}: manifest id is {}",
            manifest.plugin.id
        ));
    }
    if is_system_manifest(&manifest)
        || existing
            .as_ref()
            .map(|record| record.trust_class == "system")
            .unwrap_or(false)
    {
        return Err(format!(
            "plugin {name}: system plugin cannot be managed by apply"
        ));
    }
    if let Some(previous) = desired_manifests.get(name) {
        let _ = previous;
    }
    let manifest_stored = if spec.manifest.is_some() {
        path_for_record(&system.config.plugin_dir, &manifest_path)
    } else {
        existing
            .as_ref()
            .map(|record| record.manifest_path.clone())
            .unwrap_or_else(|| path_for_record(&system.config.plugin_dir, &manifest_path))
    };
    let library_path = if let Some(raw) = &spec.library {
        resolve_plugin_path(&system.config.plugin_dir, raw)
    } else if let Some(existing) = &existing {
        resolve_plugin_path(&system.config.plugin_dir, &existing.library_path)
    } else {
        let dir = manifest_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        find_single_library(dir)?
    };
    if !library_path.is_file() {
        return Err(format!(
            "plugin {name}: library not found: {}",
            library_path.display()
        ));
    }
    if let Some(mount) = &spec.mount {
        validate_mount(mount)?;
    }
    let mount = spec
        .mount
        .clone()
        .or_else(|| existing.as_ref().and_then(|record| record.mount.clone()))
        .or_else(|| manifest.plugin.mount.clone());
    if let Some(mount) = &mount {
        validate_mount(mount)?;
    }
    verify_library(
        &library_path,
        &manifest,
        &system.trust_store,
        system.config.trust_policy,
        false,
    )
    .map_err(|e| format!("plugin {name}: trust check failed: {e}"))?;
    let artifact_hash = artifact_hash_hex(&library_path)
        .map_err(|e| format!("plugin {name}: hash library: {e}"))?;
    let version = spec
        .version
        .clone()
        .unwrap_or_else(|| manifest.plugin.version.clone());
    let priority = spec.priority.unwrap_or(manifest.plugin.priority);
    let concurrency = spec
        .concurrency
        .unwrap_or(manifest.plugin.concurrency as u32)
        .max(1);
    let record = PluginRecord {
        plugin_id: name.to_string(),
        version,
        mount,
        manifest_path: manifest_stored,
        library_path: path_for_record(&system.config.plugin_dir, &library_path),
        enabled: spec
            .enabled
            .or_else(|| existing.as_ref().map(|record| record.enabled))
            .unwrap_or(true),
        auto_load: spec
            .auto_load
            .or_else(|| existing.as_ref().map(|record| record.auto_load))
            .unwrap_or(true),
        artifact_hash,
        state_schema: manifest.plugin.state_schema,
        priority,
        concurrency,
        declared_mount: manifest.plugin.mount.clone(),
        trust_class: existing
            .as_ref()
            .map(|record| record.trust_class.clone())
            .unwrap_or_else(|| "ordinary".into()),
    };
    Ok(PluginChange {
        plugin_id: name.to_string(),
        existing,
        record,
        manifest,
        library_abs: library_path,
    })
}

pub(crate) fn validate_desired_state(
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
) -> Result<(), String> {
    // Mount overlap checks for ordinary plugins.
    let mut mounts: Vec<(String, String)> = Vec::new();
    for (plugin_id, record) in plugins {
        if record.trust_class == "system" || plugin_id == "nexusdb" || plugin_id == "cli-control" {
            continue;
        }
        if let Some(mount) = &record.mount {
            let Some(mount) = normalize_path(mount) else {
                return Err(format!("plugin {plugin_id}: invalid mount {mount}"));
            };
            if mount == "/system" || mount.starts_with("/system/") {
                return Err(format!(
                    "plugin {plugin_id}: ordinary plugin cannot mount {mount}"
                ));
            }
            for (other_id, other_mount) in &mounts {
                if is_path_within(&mount, other_mount) || is_path_within(other_mount, &mount) {
                    return Err(format!(
                        "mount conflict between {plugin_id} ({mount}) and {other_id} ({other_mount})"
                    ));
                }
            }
            mounts.push((plugin_id.clone(), mount));
        }
    }

    // Effective service conflicts.
    let mut routes: BTreeMap<String, Vec<(String, u32)>> = BTreeMap::new();
    for (plugin_id, record) in plugins {
        let Some(manifest) = manifests.get(plugin_id) else {
            continue;
        };
        if !record.enabled || !record.auto_load {
            continue;
        }
        for service in manifest.effective_services(record.mount.as_deref()) {
            if let Some(mount) = &record.mount {
                if record.trust_class != "system"
                    && plugin_id != "nexusdb"
                    && plugin_id != "cli-control"
                    && !is_path_within(mount, &service.effective_path)
                {
                    return Err(format!(
                        "plugin {plugin_id}: service {} is outside mount {mount}",
                        service.effective_path
                    ));
                }
            }
            routes
                .entry(service.effective_path)
                .or_default()
                .push((plugin_id.clone(), record.priority));
        }
    }
    for (path, entries) in &routes {
        let mut priorities: Vec<u32> = entries.iter().map(|(_, priority)| *priority).collect();
        priorities.sort_unstable();
        priorities.dedup();
        if priorities.len() < entries.len() {
            // Multiple entries sharing a priority: reject when they are distinct plugins.
            let mut seen = HashSet::new();
            for (plugin_id, priority) in entries {
                if !seen.insert((priority, plugin_id)) {
                    continue;
                }
                let same_priority = entries
                    .iter()
                    .filter(|(other, other_priority)| {
                        other_priority == priority && other != plugin_id
                    })
                    .count();
                if same_priority > 0 {
                    return Err(format!(
                        "provider conflict for {path}: multiple providers with priority {priority}"
                    ));
                }
            }
        }
    }

    // Import resolution and version compatibility.
    let mut providers: HashMap<String, Vec<(String, u32, u32)>> = HashMap::new();
    for (plugin_id, record) in plugins {
        if !record.enabled || !record.auto_load {
            continue;
        }
        let Some(manifest) = manifests.get(plugin_id) else {
            continue;
        };
        for provide in &manifest.provides {
            providers.entry(provide.path.clone()).or_default().push((
                plugin_id.clone(),
                provide.version,
                manifest.plugin.priority,
            ));
        }
    }
    for entries in providers.values_mut() {
        entries.sort_by(|left, right| right.2.cmp(&left.2).then_with(|| left.0.cmp(&right.0)));
    }
    for (plugin_id, record) in plugins {
        if !record.enabled || !record.auto_load {
            continue;
        }
        let Some(manifest) = manifests.get(plugin_id) else {
            continue;
        };
        for import in &manifest.imports {
            let Some(entries) = providers.get(&import.path) else {
                if import.optional {
                    continue;
                }
                return Err(format!(
                    "plugin {plugin_id}: required import {} has no provider",
                    import.path
                ));
            };
            let best_priority = entries[0].2;
            let best_count = entries
                .iter()
                .filter(|entry| entry.2 == best_priority)
                .count();
            if best_count > 1 {
                return Err(format!(
                    "provider conflict for {}: multiple providers with priority {best_priority}",
                    import.path
                ));
            }
            let (provider_id, version, _) = &entries[0];
            if provider_id == plugin_id {
                return Err(format!(
                    "plugin {plugin_id}: imports its own interface {}",
                    import.path
                ));
            }
            if *version != import.version {
                if import.optional {
                    continue;
                }
                return Err(format!(
                    "plugin {plugin_id}: import {} v{} incompatible with provider {provider_id} v{}",
                    import.path, import.version, version
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn compute_paths(
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
) -> Result<Vec<PathRecord>, String> {
    let mut chosen: BTreeMap<String, (PathRecord, u32)> = BTreeMap::new();
    let mut ids: Vec<String> = plugins.keys().cloned().collect();
    ids.sort();
    for plugin_id in ids {
        let record = &plugins[&plugin_id];
        let Some(manifest) = manifests.get(&plugin_id) else {
            continue;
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
