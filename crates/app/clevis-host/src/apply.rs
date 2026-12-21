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
struct ApplyEnvelope {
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
struct ResourceDoc {
    api_version: String,
    kind: String,
    metadata: ResourceMetadata,
    spec: serde_yaml::Value,
}

#[derive(Debug, Deserialize)]
struct ResourceMetadata {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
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
    #[serde(default)]
    priority: Option<u32>,
    #[serde(default)]
    concurrency: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct GrantSpecYaml {
    services: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteSpecYaml {
    target_kind: String,
}

enum Resource {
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

struct ExplicitResource {
    kind: String,
    name: String,
    plugin_spec: Option<PluginSpecYaml>,
    grant_services: Option<Vec<String>>,
}

struct PluginChange {
    plugin_id: String,
    existing: Option<PluginRecord>,
    record: PluginRecord,
    manifest: Manifest,
    library_abs: PathBuf,
}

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

fn deletion_keys_in_namespace(
    deletions: &BTreeMap<(String, String), (String, String)>,
    namespace: &str,
) -> Vec<(String, String)> {
    deletions
        .iter()
        .filter(|(_, (ns, _))| ns == namespace)
        .map(|(key, _)| key.clone())
        .collect()
}

fn parse_envelope(payload: &[u8]) -> Result<(String, String, bool, bool), String> {
    if payload.first() == Some(&b'{') {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) {
            if value.get("yaml").is_some() {
                let envelope: ApplyEnvelope = serde_json::from_value(value)
                    .map_err(|e| format!("parse apply envelope: {e}"))?;
                let namespace = envelope.namespace.unwrap_or_else(|| "default".into());
                validate_namespace(&namespace)?;
                return Ok((envelope.yaml, namespace, envelope.prune, envelope.dry_run));
            }
        }
    }
    let text = std::str::from_utf8(payload)
        .map_err(|e| format!("apply payload is not UTF-8: {e}"))?
        .to_string();
    Ok((text, "default".into(), false, false))
}

fn parse_resources(yaml: &str, default_namespace: &str) -> Result<Vec<Resource>, String> {
    let mut resources = Vec::new();
    for document in serde_yaml::Deserializer::from_str(yaml) {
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
        let namespace = doc
            .metadata
            .namespace
            .unwrap_or_else(|| default_namespace.to_string());
        validate_namespace(&namespace)?;
        match doc.kind.as_str() {
            "Plugin" => {
                let spec: PluginSpecYaml = serde_yaml::from_value(doc.spec.clone())
                    .map_err(|e| format!("plugin {name}: invalid spec: {e}"))?;
                let spec_hash = spec_hash("Plugin", &name, &doc.spec);
                resources.push(Resource::Plugin {
                    namespace,
                    name,
                    spec,
                    spec_hash,
                });
            }
            "Grant" => {
                let spec: GrantSpecYaml = serde_yaml::from_value(doc.spec.clone())
                    .map_err(|e| format!("grant {name}: invalid spec: {e}"))?;
                let spec_hash = spec_hash("Grant", &name, &doc.spec);
                resources.push(Resource::Grant {
                    namespace,
                    name,
                    spec,
                    spec_hash,
                });
            }
            "Delete" => {
                let spec: DeleteSpecYaml = serde_yaml::from_value(doc.spec.clone())
                    .map_err(|e| format!("delete {name}: invalid spec: {e}"))?;
                resources.push(Resource::Delete {
                    namespace,
                    name,
                    target_kind: spec.target_kind,
                });
            }
            other => return Err(format!("unsupported kind: {other}")),
        }
    }
    if resources.is_empty() {
        return Err("no resources found in yaml".into());
    }
    Ok(resources)
}

fn spec_hash(kind: &str, name: &str, spec: &serde_yaml::Value) -> String {
    let canonical = serde_json::to_string(&serde_json::json!({
        "kind": kind,
        "name": name,
        "spec": spec
    }))
    .unwrap_or_default();
    hex_encode(&sha256_bytes(canonical.as_bytes()))
}

fn build_plugin_change(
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

fn validate_desired_state(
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

fn compute_paths(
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

fn validate_mount(mount: &str) -> Result<(), String> {
    let Some(normalized) = normalize_path(mount) else {
        return Err(format!("invalid mount path: {mount}"));
    };
    if clevis_rpc::grant_touches_system(&normalized) {
        return Err(format!(
            "mount path is reserved for system plugins: {mount}"
        ));
    }
    Ok(())
}

fn validate_service(service: &str) -> Result<(), String> {
    if normalize_path(service).is_none() {
        return Err(format!("invalid service path: {service}"));
    }
    Ok(())
}

fn validate_namespace(namespace: &str) -> Result<(), String> {
    if namespace.is_empty()
        || namespace.len() > 128
        || !namespace
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(format!("invalid namespace: {namespace}"));
    }
    Ok(())
}

pub(crate) fn _keep_reload_helper(_: &HostSystem) {
    let _ = reload_plugin_record;
}
