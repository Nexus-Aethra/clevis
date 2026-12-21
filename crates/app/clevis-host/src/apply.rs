use crate::adapter::PluginRecord;
use crate::system::{
    find_single_library, path_for_record, path_records, resolve_plugin_path, HostSystem,
};
use clevis_core::PluginSpec;
use clevis_manifest::Manifest;
use clevis_rpc::ReloadRequest;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

const API_VERSION: &str = "clevis/v1";
const RESERVED_GRANT_IDS: &[&str] = &["host", "cli", "cli-control"];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub applied: Vec<AppliedResource>,
    pub snapshot_seq: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedResource {
    pub kind: String,
    pub name: String,
    pub action: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceDoc {
    api_version: String,
    kind: String,
    metadata: ResourceMetadata,
    spec: serde_yaml::Value,
}

#[derive(Debug, Deserialize)]
struct ResourceMetadata {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginSpecYaml {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    mount: Option<String>,
    #[serde(default)]
    manifest: Option<String>,
    #[serde(default)]
    library: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    auto_load: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct GrantSpecYaml {
    services: Vec<String>,
}

enum Resource {
    Plugin { name: String, spec: PluginSpecYaml },
    Grant { name: String, spec: GrantSpecYaml },
}

struct PluginChange {
    plugin_id: String,
    existing: Option<PluginRecord>,
    record: PluginRecord,
    manifest: Manifest,
}

pub fn apply_yaml(system: &mut HostSystem, yaml: &[u8]) -> Result<ApplyResult, String> {
    let resources = parse_resources(yaml)?;
    let status = system.runtime.status().map_err(|e| e.to_string())?;
    let loaded_ids: HashSet<String> = status
        .current
        .iter()
        .map(|generation| generation.plugin_id.clone())
        .collect();
    let current_permissions = system.runtime.permissions();

    let mut desired_plugins = system.plugins.clone();
    let mut desired_manifests = system.manifests.clone();
    let mut desired_permissions = current_permissions.clone();
    let mut applied = Vec::new();
    let mut changed = Vec::new();
    let mut permissions_changed = false;

    for resource in resources {
        match resource {
            Resource::Plugin { name, spec } => {
                let change = build_plugin_change(system, &desired_plugins, &name, &spec)?;
                let action = match &change.existing {
                    None => "created",
                    Some(old) if old != &change.record => "updated",
                    Some(_) => "unchanged",
                };
                if action != "unchanged" {
                    desired_plugins.insert(name.clone(), change.record.clone());
                    desired_manifests.insert(name.clone(), change.manifest.clone());
                    changed.push(change);
                }
                applied.push(AppliedResource {
                    kind: "Plugin".into(),
                    name,
                    action: action.into(),
                });
            }
            Resource::Grant { name, spec } => {
                if RESERVED_GRANT_IDS.contains(&name.as_str()) {
                    return Err(format!(
                        "grant {name}: internal identity cannot be managed by apply"
                    ));
                }
                let mut services = BTreeSet::new();
                for service in spec.services {
                    validate_service(&service)?;
                    if service.starts_with("/system/") {
                        return Err(format!(
                            "grant {name}: system services cannot be granted to plugins: {service}"
                        ));
                    }
                    services.insert(service);
                }
                let services: Vec<String> = services.into_iter().collect();
                let mut old_services = desired_permissions
                    .grants
                    .get(&name)
                    .cloned()
                    .unwrap_or_default();
                old_services.sort();
                old_services.dedup();
                let action = if old_services == services {
                    "unchanged"
                } else {
                    permissions_changed = true;
                    desired_permissions.grants.remove(&name);
                    if !services.is_empty() {
                        desired_permissions.grants.insert(name.clone(), services);
                    }
                    "updated"
                };
                applied.push(AppliedResource {
                    kind: "Grant".into(),
                    name,
                    action: action.into(),
                });
            }
        }
    }

    if !changed.is_empty() {
        let mut all_paths = Vec::new();
        let mut path_owner: HashMap<String, String> = HashMap::new();
        let mut plugin_ids: Vec<String> = desired_plugins.keys().cloned().collect();
        plugin_ids.sort();
        for plugin_id in plugin_ids {
            let record = desired_plugins
                .get(&plugin_id)
                .ok_or_else(|| format!("missing record for {plugin_id}"))?;
            let manifest = desired_manifests
                .get(&plugin_id)
                .ok_or_else(|| format!("missing manifest for {plugin_id}"))?;
            for path in path_records(&plugin_id, record.mount.as_deref(), manifest) {
                if let Some(existing) = path_owner.get(&path.path) {
                    if existing != &path.plugin_id {
                        return Err(format!(
                            "path conflict: {} owned by {} and {}",
                            path.path, existing, path.plugin_id
                        ));
                    }
                } else {
                    path_owner.insert(path.path.clone(), path.plugin_id.clone());
                    all_paths.push(path);
                }
            }
        }

        // Runtime load/reload first; only commit registry changes if they succeed.
        for change in &changed {
            if !change.record.enabled || !change.record.auto_load {
                continue;
            }
            let library_abs =
                resolve_plugin_path(&system.config.plugin_dir, &change.record.library_path);
            if !loaded_ids.contains(&change.plugin_id) {
                system
                    .runtime
                    .load_plugin(
                        &library_abs,
                        PluginSpec {
                            id: change.plugin_id.clone(),
                            services: change.manifest.service_paths(),
                            reloadable: true,
                            persist_config: true,
                        },
                        &[],
                    )
                    .map_err(|e| format!("load plugin {}: {e}", change.plugin_id))?;
            } else if let Some(existing) = &change.existing {
                if existing.library_path != change.record.library_path
                    || existing.manifest_path != change.record.manifest_path
                {
                    system
                        .runtime
                        .reload_plugin(ReloadRequest {
                            plugin_id: change.plugin_id.clone(),
                            services: change.manifest.service_paths(),
                            library_path: library_abs.to_string_lossy().into_owned(),
                            config: Vec::new(),
                        })
                        .map_err(|e| format!("reload plugin {}: {e}", change.plugin_id))?;
                }
            }
        }

        for change in &changed {
            system
                .control
                .put_plugin(&change.record)
                .map_err(|e| format!("persist plugin {}: {e}", change.plugin_id))?;
            system
                .plugins
                .insert(change.plugin_id.clone(), change.record.clone());
            system
                .manifests
                .insert(change.plugin_id.clone(), change.manifest.clone());
        }
        system
            .control
            .replace_all_paths(&all_paths)
            .map_err(|e| format!("persist paths: {e}"))?;
        system.sync_plugin_mounts();
    }

    if permissions_changed {
        system.runtime.replace_permissions(desired_permissions);
        system.sync_grants()?;
    }

    let snapshot_seq = system.write_snapshot("apply")?;
    Ok(ApplyResult {
        applied,
        snapshot_seq,
    })
}

fn build_plugin_change(
    system: &HostSystem,
    desired_plugins: &HashMap<String, PluginRecord>,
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
    let record = PluginRecord {
        plugin_id: name.to_string(),
        version: spec
            .version
            .clone()
            .or_else(|| existing.as_ref().map(|record| record.version.clone()))
            .unwrap_or_else(|| manifest.plugin.version.clone()),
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
    };
    Ok(PluginChange {
        plugin_id: name.to_string(),
        existing,
        record,
        manifest,
    })
}

fn parse_resources(yaml: &[u8]) -> Result<Vec<Resource>, String> {
    let mut resources = Vec::new();
    let mut seen = HashSet::new();
    for document in serde_yaml::Deserializer::from_slice(yaml) {
        let value = serde_yaml::Value::deserialize(document)
            .map_err(|e| format!("parse yaml document: {e}"))?;
        if value.is_null() {
            continue;
        }
        let doc: ResourceDoc =
            serde_yaml::from_value(value).map_err(|e| format!("parse resource document: {e}"))?;
        if doc.api_version != API_VERSION {
            return Err(format!(
                "unsupported apiVersion: {} (expected {API_VERSION})",
                doc.api_version
            ));
        }
        let name = doc.metadata.name.trim().to_string();
        if name.is_empty() {
            return Err("metadata.name is empty".into());
        }
        if !seen.insert((doc.kind.clone(), name.clone())) {
            return Err(format!("duplicate resource {} {}", doc.kind, name));
        }
        match doc.kind.as_str() {
            "Plugin" => {
                let spec: PluginSpecYaml = serde_yaml::from_value(doc.spec)
                    .map_err(|e| format!("plugin {name}: invalid spec: {e}"))?;
                resources.push(Resource::Plugin { name, spec });
            }
            "Grant" => {
                let spec: GrantSpecYaml = serde_yaml::from_value(doc.spec)
                    .map_err(|e| format!("grant {name}: invalid spec: {e}"))?;
                resources.push(Resource::Grant { name, spec });
            }
            other => return Err(format!("unsupported kind: {other}")),
        }
    }
    if resources.is_empty() {
        return Err("no resources found in yaml".into());
    }
    Ok(resources)
}

fn validate_mount(mount: &str) -> Result<(), String> {
    if mount.trim().is_empty() || !mount.starts_with('/') || mount.contains("..") {
        return Err(format!("invalid mount path: {mount}"));
    }
    if mount == "/system" || mount.starts_with("/system/") {
        return Err(format!(
            "mount path is reserved for system plugins: {mount}"
        ));
    }
    Ok(())
}

fn validate_service(service: &str) -> Result<(), String> {
    if service.trim().is_empty() || !service.starts_with('/') || service.contains("..") {
        return Err(format!("invalid service path: {service}"));
    }
    Ok(())
}
