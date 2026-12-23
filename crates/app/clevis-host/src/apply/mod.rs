use crate::adapter::{PathRecord, PluginRecord};
use crate::control::reload_plugin_record;
use crate::system::{
    build_plugin_spec, find_single_library, is_system_manifest, path_for_record, path_records,
    resolve_plugin_path, HostSystem,
};
use clevis_manifest::{is_path_within, normalize_path, Manifest};
use clevis_rpc::AppliedResourceRecord;
use clevis_rpc::ReloadRequest;
use clevis_trust::{artifact_hash_hex, hex_encode, sha256_bytes, verify_library};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

const API_VERSION: &str = "clevis/v1";
const RESERVED_GRANT_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb"];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub applied: Vec<AppliedResource>,
    pub snapshot_seq: u64,
    pub dry_run: bool,
    pub pruned: usize,
    pub namespaces: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedResource {
    pub kind: String,
    pub name: String,
    pub action: String,
    pub namespace: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ApplyEnvelope {
    yaml: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    prune: bool,
    #[serde(default, rename = "dryRun")]
    dry_run: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceDoc {
    api_version: String,
    kind: String,
    metadata: ResourceMetadata,
    spec: serde_yaml::Value,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ResourceMetadata {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PluginSpecYaml {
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
    #[serde(default)]
    priority: Option<u32>,
    #[serde(default)]
    concurrency: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GrantSpecYaml {
    services: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeleteSpecYaml {
    target_kind: String,
}

pub(crate) enum Resource {
    Plugin {
        namespace: String,
        name: String,
        spec: PluginSpecYaml,
        spec_hash: String,
    },
    Grant {
        namespace: String,
        name: String,
        spec: GrantSpecYaml,
        spec_hash: String,
    },
    Delete {
        namespace: String,
        name: String,
        target_kind: String,
    },
}

pub(crate) struct ExplicitResource {
    kind: String,
    name: String,
    plugin_spec: Option<PluginSpecYaml>,
    grant_services: Option<Vec<String>>,
}

pub(crate) struct PluginChange {
    plugin_id: String,
    existing: Option<PluginRecord>,
    record: PluginRecord,
    manifest: Manifest,
    library_abs: PathBuf,
}

mod parse;
mod plan;
mod validate;

pub(crate) use parse::*;
pub(crate) use plan::*;
pub(crate) use validate::*;

pub fn apply_payload(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<ApplyResult, String> {
    let (yaml, default_namespace, prune, dry_run) = parse_envelope(payload)?;
    let resources = parse_resources(&yaml, &default_namespace)?;

    let mut explicit: Vec<ExplicitResource> = Vec::new();
    let mut explicit_by_ns: BTreeMap<String, BTreeMap<(String, String), AppliedResourceRecord>> =
        BTreeMap::new();
    let mut delete_docs: Vec<(String, String, String)> = Vec::new();
    let mut touched_namespaces: BTreeSet<String> = BTreeSet::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut action_order: Vec<(String, String, String, String)> = Vec::new();

    for resource in resources {
        match resource {
            Resource::Plugin {
                namespace,
                name,
                spec,
                spec_hash,
            } => {
                if !seen.insert(("Plugin".into(), name.clone())) {
                    return Err(format!("duplicate Plugin resource: {name}"));
                }
                if RESERVED_GRANT_IDS.contains(&name.as_str()) {
                    return Err(format!(
                        "plugin {name}: system plugin cannot be managed by apply"
                    ));
                }
                touched_namespaces.insert(namespace.clone());
                explicit_by_ns.entry(namespace.clone()).or_default().insert(
                    ("Plugin".into(), name.clone()),
                    AppliedResourceRecord {
                        namespace: namespace.clone(),
                        kind: "Plugin".into(),
                        name: name.clone(),
                        spec_hash: spec_hash.clone(),
                    },
                );
                action_order.push((
                    "Plugin".into(),
                    name.clone(),
                    namespace.clone(),
                    String::new(),
                ));
                explicit.push(ExplicitResource {
                    kind: "Plugin".into(),
                    name,
                    plugin_spec: Some(spec),
                    grant_services: None,
                });
            }
            Resource::Grant {
                namespace,
                name,
                spec,
                spec_hash,
            } => {
                if !seen.insert(("Grant".into(), name.clone())) {
                    return Err(format!("duplicate Grant resource: {name}"));
                }
                touched_namespaces.insert(namespace.clone());
                explicit_by_ns.entry(namespace.clone()).or_default().insert(
                    ("Grant".into(), name.clone()),
                    AppliedResourceRecord {
                        namespace: namespace.clone(),
                        kind: "Grant".into(),
                        name: name.clone(),
                        spec_hash: spec_hash.clone(),
                    },
                );
                action_order.push((
                    "Grant".into(),
                    name.clone(),
                    namespace.clone(),
                    String::new(),
                ));
                explicit.push(ExplicitResource {
                    kind: "Grant".into(),
                    name,
                    plugin_spec: None,
                    grant_services: Some(spec.services),
                });
            }
            Resource::Delete {
                namespace,
                name,
                target_kind,
            } => {
                if !matches!(target_kind.as_str(), "Plugin" | "Grant") {
                    return Err(format!(
                        "delete {name}: targetKind must be Plugin or Grant, got {target_kind}"
                    ));
                }
                touched_namespaces.insert(namespace.clone());
                delete_docs.push((namespace.clone(), target_kind, name));
            }
        }
    }

    let old_applied = system
        .control
        .load_applied()
        .map_err(|e| format!("load applied resources: {e}"))?;

    // Determine pruned and explicitly deleted resources.
    let mut deletions: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    for (ns, kind, name) in &delete_docs {
        deletions.insert((kind.clone(), name.clone()), (ns.clone(), "deleted".into()));
    }
    if prune {
        for ns in &touched_namespaces {
            let explicit_keys = explicit_by_ns.get(ns).cloned().unwrap_or_default();
            for record in old_applied.iter().filter(|record| &record.namespace == ns) {
                let key = (record.kind.clone(), record.name.clone());
                if explicit_keys.contains_key(&key) {
                    continue;
                }
                let owned_elsewhere = old_applied.iter().any(|other| {
                    &other.namespace != ns && other.kind == record.kind && other.name == record.name
                });
                if owned_elsewhere {
                    continue;
                }
                deletions
                    .entry(key)
                    .or_insert((ns.clone(), "pruned".into()));
            }
        }
    }

    let current_permissions = system.runtime.permissions();
    let mut desired_plugins = system.plugins.clone();
    let mut desired_manifests = system.manifests.clone();
    let mut desired_permissions = current_permissions.clone();
    let mut applied_actions: Vec<AppliedResource> = Vec::new();
    let mut action_results: HashMap<(String, String), String> = HashMap::new();
    let mut deleted_plugins: HashSet<String> = HashSet::new();
    let mut plugin_changes: BTreeMap<String, PluginChange> = BTreeMap::new();
    let mut pruned_count = 0usize;

    // Apply deletions first so desired state is based on remaining resources.
    for ((kind, name), (namespace, reason)) in &deletions {
        match kind.as_str() {
            "Plugin" => {
                if RESERVED_GRANT_IDS.contains(&name.as_str()) {
                    return Err(format!(
                        "plugin {name}: system plugin cannot be deleted by apply"
                    ));
                }
                if let Some(record) = system.plugins.get(name) {
                    if record.trust_class == "system"
                        || record
                            .declared_mount
                            .as_deref()
                            .map(|mount| mount == "/system" || mount.starts_with("/system/"))
                            == Some(true)
                    {
                        return Err(format!(
                            "plugin {name}: system plugin cannot be deleted by apply"
                        ));
                    }
                    desired_plugins.remove(name);
                    desired_manifests.remove(name);
                    desired_permissions.grants.remove(name);
                    deleted_plugins.insert(name.clone());
                    action_results.insert((kind.clone(), name.clone()), reason.clone());
                    if reason == "pruned" {
                        pruned_count += 1;
                    }
                    applied_actions.push(AppliedResource {
                        kind: kind.clone(),
                        name: name.clone(),
                        action: reason.clone(),
                        namespace: namespace.clone(),
                    });
                } else if reason == "deleted" {
                    action_results.insert((kind.clone(), name.clone()), "unchanged".into());
                }
            }
            "Grant" => {
                if RESERVED_GRANT_IDS.contains(&name.as_str()) {
                    return Err(format!(
                        "grant {name}: internal identity cannot be deleted by apply"
                    ));
                }
                if system
                    .plugins
                    .get(name)
                    .map(|record| record.trust_class == "system")
                    .unwrap_or(false)
                {
                    return Err(format!(
                        "grant {name}: system plugin grants cannot be managed by apply"
                    ));
                }
                if desired_permissions.grants.remove(name).is_some() {
                    action_results.insert((kind.clone(), name.clone()), reason.clone());
                    if reason == "pruned" {
                        pruned_count += 1;
                    }
                    applied_actions.push(AppliedResource {
                        kind: kind.clone(),
                        name: name.clone(),
                        action: reason.clone(),
                        namespace: namespace.clone(),
                    });
                } else if reason == "deleted" {
                    action_results.insert((kind.clone(), name.clone()), "unchanged".into());
                }
            }
            _ => {}
        }
    }

    // Process explicit Plugin and Grant documents.
    for resource in &explicit {
        match resource.kind.as_str() {
            "Plugin" => {
                let spec = resource
                    .plugin_spec
                    .as_ref()
                    .ok_or_else(|| format!("plugin {}: missing spec", resource.name))?;
                let change = build_plugin_change(
                    system,
                    &desired_plugins,
                    &desired_manifests,
                    &resource.name,
                    spec,
                )?;
                let action = match &change.existing {
                    None => "created",
                    Some(old) if old != &change.record => "updated",
                    Some(_) => "unchanged",
                };
                if action != "unchanged" {
                    desired_plugins.insert(change.plugin_id.clone(), change.record.clone());
                    desired_manifests.insert(change.plugin_id.clone(), change.manifest.clone());
                    plugin_changes.insert(change.plugin_id.clone(), change);
                }
                action_results.insert(("Plugin".into(), resource.name.clone()), action.into());
            }
            "Grant" => {
                let services = resource
                    .grant_services
                    .as_ref()
                    .ok_or_else(|| format!("grant {}: missing services", resource.name))?;
                if RESERVED_GRANT_IDS.contains(&resource.name.as_str()) {
                    return Err(format!(
                        "grant {}: internal identity cannot be managed by apply",
                        resource.name
                    ));
                }
                if system
                    .plugins
                    .get(&resource.name)
                    .map(|record| record.trust_class == "system")
                    .unwrap_or(false)
                {
                    return Err(format!(
                        "grant {}: system plugin grants cannot be managed by apply",
                        resource.name
                    ));
                }
                let mut normalized = BTreeSet::new();
                for service in services {
                    validate_service(service)?;
                    let canonical = clevis_rpc::canonical_grant_path(service).ok_or_else(|| {
                        format!("grant {}: invalid grant path: {service}", resource.name)
                    })?;
                    if clevis_rpc::grant_touches_system(&canonical) {
                        return Err(format!(
                            "grant {}: system services cannot be granted to plugins: {service}",
                            resource.name
                        ));
                    }
                    normalized.insert(canonical);
                }
                let services: Vec<String> = normalized.into_iter().collect();
                let had_grant = desired_permissions.grants.contains_key(&resource.name);
                let mut old_services = desired_permissions
                    .grants
                    .get(&resource.name)
                    .cloned()
                    .unwrap_or_default();
                old_services.sort();
                old_services.dedup();
                let action = if old_services == services {
                    "unchanged"
                } else if !had_grant {
                    "created"
                } else {
                    "updated"
                };
                if action != "unchanged" {
                    desired_permissions.grants.remove(&resource.name);
                    if !services.is_empty() {
                        desired_permissions
                            .grants
                            .insert(resource.name.clone(), services);
                    }
                }
                action_results.insert(("Grant".into(), resource.name.clone()), action.into());
            }
            _ => {}
        }
    }

    validate_desired_state(&desired_plugins, &desired_manifests)?;

    // Build ordered action list: explicit documents first, then deletions/prunes.
    for (kind, name, namespace, _) in &action_order {
        let action = action_results
            .get(&(kind.clone(), name.clone()))
            .cloned()
            .unwrap_or_else(|| "unchanged".into());
        applied_actions.push(AppliedResource {
            kind: kind.clone(),
            name: name.clone(),
            action,
            namespace: namespace.clone(),
        });
    }

    let mut namespaces: Vec<String> = touched_namespaces.iter().cloned().collect();
    namespaces.sort();
    let loaded_ids: HashSet<String> = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .into_iter()
        .map(|generation| generation.plugin_id)
        .collect();

    if dry_run {
        return Ok(ApplyResult {
            applied: applied_actions,
            snapshot_seq: 0,
            dry_run: true,
            pruned: pruned_count,
            namespaces,
        });
    }

    // Execute runtime unloads for deleted plugins.
    for plugin_id in &deleted_plugins {
        if loaded_ids.contains(plugin_id) {
            system
                .runtime
                .unload_plugin(plugin_id, false)
                .map_err(|e| format!("unload deleted plugin {plugin_id}: {e}"))?;
        }
        system
            .control
            .delete_plugin(plugin_id)
            .map_err(|e| format!("delete plugin {plugin_id}: {e}"))?;
    }

    // Execute runtime loads/reloads/unloads for changed plugins.
    for (plugin_id, change) in &plugin_changes {
        let record = &change.record;
        let active = record.enabled && record.auto_load;
        if !active {
            if loaded_ids.contains(plugin_id) {
                system
                    .runtime
                    .unload_plugin(plugin_id, false)
                    .map_err(|e| format!("unload plugin {plugin_id}: {e}"))?;
            }
            continue;
        }
        let old_schema = change.existing.as_ref().map(|old| old.state_schema.max(1));
        let spec = build_plugin_spec(
            &change.manifest,
            record.mount.as_deref(),
            old_schema,
            system.config.default_concurrency,
            false,
        );
        if loaded_ids.contains(plugin_id) {
            let request = ReloadRequest {
                plugin_id: plugin_id.clone(),
                services: spec.services.clone(),
                logical_services: spec.logical_services.clone(),
                imports: Some(spec.imports.clone()),
                interfaces: spec.interfaces.clone(),
                library_path: change.library_abs.to_string_lossy().into_owned(),
                config: Vec::new(),
                version: change.manifest.plugin.version.clone(),
                declared_mount: change.manifest.plugin.mount.clone(),
                mount: spec.mount.clone(),
                interface_hash: change.manifest.interface_hash(),
                state_schema: change.manifest.plugin.state_schema,
                priority: change.record.priority,
                concurrency: change.record.concurrency.max(1) as usize,
                system: false,
                backend: change.manifest.plugin.backend.clone(),
            };
            system
                .runtime
                .reload_plugin(request)
                .map_err(|e| format!("reload plugin {plugin_id}: {e}"))?;
        } else {
            let library_abs = resolve_plugin_path(&system.config.plugin_dir, &record.library_path);
            system
                .runtime
                .load_plugin(&library_abs, spec, &[])
                .map_err(|e| format!("load plugin {plugin_id}: {e}"))?;
        }
    }

    // Persist plugin records and maps.
    for plugin_id in &deleted_plugins {
        system.plugins.remove(plugin_id);
        system.manifests.remove(plugin_id);
    }
    for (plugin_id, change) in &plugin_changes {
        system
            .control
            .put_plugin(&change.record)
            .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
        system
            .plugins
            .insert(plugin_id.clone(), change.record.clone());
        system
            .manifests
            .insert(plugin_id.clone(), change.manifest.clone());
    }
    let all_paths = compute_paths(&desired_plugins, &desired_manifests)?;
    system
        .control
        .replace_all_paths(&all_paths)
        .map_err(|e| format!("persist paths: {e}"))?;

    if desired_permissions != current_permissions {
        system.runtime.replace_permissions(desired_permissions);
        system.sync_grants()?;
    } else {
        system.sync_grants()?;
    }
    system.recompute_inherited_permissions();
    system.sync_plugin_mounts();

    // Persist applied resource ownership per touched namespace.
    for ns in &touched_namespaces {
        let mut next = if prune {
            BTreeMap::new()
        } else {
            old_applied
                .iter()
                .filter(|record| &record.namespace == ns)
                .cloned()
                .map(|record| ((record.kind.clone(), record.name.clone()), record))
                .collect::<BTreeMap<_, _>>()
        };
        for (kind, name) in deletion_keys_in_namespace(&deletions, ns) {
            next.remove(&(kind, name));
        }
        for (key, record) in explicit_by_ns.get(ns).cloned().unwrap_or_default() {
            next.insert(key, record);
        }
        let mut records: Vec<AppliedResourceRecord> = next.into_values().collect();
        records.sort_by(|left, right| {
            left.kind
                .cmp(&right.kind)
                .then_with(|| left.name.cmp(&right.name))
        });
        system
            .control
            .replace_applied(ns, &records)
            .map_err(|e| format!("persist applied resources for {ns}: {e}"))?;
    }

    system.sync_plugin_mounts();
    let snapshot_seq = system.write_snapshot("apply")?;
    system.audit(
        actor,
        "apply",
        &namespaces.join(","),
        "ok",
        &format!(
            "actions={} pruned={} dry_run=false",
            applied_actions.len(),
            pruned_count
        ),
    );
    Ok(ApplyResult {
        applied: applied_actions,
        snapshot_seq,
        dry_run: false,
        pruned: pruned_count,
        namespaces,
    })
}

pub(crate) fn _keep_reload_helper(_: &HostSystem) {
    let _ = reload_plugin_record;
}
