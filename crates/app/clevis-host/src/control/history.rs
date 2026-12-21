use crate::adapter::SnapshotResponse;
use crate::system::HostSystem;
use clevis_rpc::{ControlSnapshot, PermissionStore, PluginSnapshot};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const RESERVED_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb"];

fn parse_payload<T: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<T, String> {
    if payload.is_empty() {
        serde_json::from_slice(b"{}").map_err(|e| format!("parse request: {e}"))
    } else {
        serde_json::from_slice(payload).map_err(|e| format!("parse request: {e}"))
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|e| format!("encode response: {e}"))
}

#[derive(Debug, Deserialize)]
struct ListPayload {
    #[serde(default = "default_list_limit")]
    limit: u32,
}

fn default_list_limit() -> u32 {
    20
}

pub(super) fn list(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ListPayload = parse_payload(payload)?;
    let snapshots = system
        .control
        .list_snapshots(request.limit.min(256))
        .map_err(|e| format!("list snapshots: {e}"))?;
    to_json(&json!({"snapshots": snapshots}))
}

#[derive(Debug, Deserialize)]
struct SeqPayload {
    #[serde(default)]
    seq: Option<u64>,
}

pub(crate) fn load_snapshot(
    system: &HostSystem,
    seq: u64,
) -> Result<(SnapshotResponse, ControlSnapshot), String> {
    let response = system
        .control
        .get_snapshot(seq)
        .map_err(|e| format!("load snapshot {seq}: {e}"))?
        .ok_or_else(|| format!("snapshot {seq} not found"))?;
    let snapshot: ControlSnapshot = serde_json::from_slice(&response.payload)
        .map_err(|e| format!("decode snapshot {seq}: {e}"))?;
    Ok((response, snapshot))
}

pub(super) fn get(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: SeqPayload = parse_payload(payload)?;
    let response = match request.seq {
        Some(seq) => system
            .control
            .get_snapshot(seq)
            .map_err(|e| format!("load snapshot {seq}: {e}"))?,
        None => system
            .control
            .latest_snapshot()
            .map_err(|e| format!("load latest snapshot: {e}"))?,
    }
    .ok_or_else(|| "snapshot not found".to_string())?;
    let snapshot: ControlSnapshot = serde_json::from_slice(&response.payload)
        .map_err(|e| format!("decode snapshot {}: {e}", response.seq))?;
    to_json(&json!({
        "seq": response.seq,
        "timestamp_ms": response.timestamp_ms,
        "reason": response.reason,
        "snapshot": snapshot
    }))
}

#[derive(Debug, Deserialize)]
struct DiffPayload {
    from: u64,
    to: u64,
}

pub(super) fn diff(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: DiffPayload = parse_payload(payload)?;
    let (_, from) = load_snapshot(system, request.from)?;
    let (_, to) = load_snapshot(system, request.to)?;
    let from_map: BTreeMap<String, PluginSnapshot> = from
        .plugins
        .iter()
        .cloned()
        .map(|plugin| (plugin.plugin_id.clone(), plugin))
        .collect();
    let to_map: BTreeMap<String, PluginSnapshot> = to
        .plugins
        .iter()
        .cloned()
        .map(|plugin| (plugin.plugin_id.clone(), plugin))
        .collect();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    for (id, plugin) in &to_map {
        match from_map.get(id) {
            None => added.push(plugin.clone()),
            Some(old) => {
                let mut changes = serde_json::Map::new();
                let mut record =
                    |field: &str, before: serde_json::Value, after: serde_json::Value| {
                        if before != after {
                            changes.insert(field.to_string(), json!({"from": before, "to": after}));
                        }
                    };
                record("path", json!(old.path), json!(plugin.path));
                record("version", json!(old.version), json!(plugin.version));
                record(
                    "generation",
                    json!(old.generation),
                    json!(plugin.generation),
                );
                record("state", json!(old.state), json!(plugin.state));
                record("enabled", json!(old.enabled), json!(plugin.enabled));
                record("services", json!(old.services), json!(plugin.services));
                record("grants", json!(old.grants), json!(plugin.grants));
                record(
                    "artifact_hash",
                    json!(old.artifact_hash),
                    json!(plugin.artifact_hash),
                );
                record(
                    "state_schema",
                    json!(old.state_schema),
                    json!(plugin.state_schema),
                );
                record("priority", json!(old.priority), json!(plugin.priority));
                if !changes.is_empty() {
                    changed.push(json!({
                        "plugin_id": id,
                        "changes": changes
                    }));
                }
            }
        }
    }
    for (id, plugin) in &from_map {
        if !to_map.contains_key(id) {
            removed.push(plugin.clone());
        }
    }
    to_json(&json!({
        "from": request.from,
        "to": request.to,
        "added": added,
        "removed": removed,
        "changed": changed
    }))
}

#[derive(Debug, Deserialize)]
struct RestorePayload {
    seq: u64,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Clone)]
struct RestoreAction {
    plugin_id: String,
    action: String,
    detail: String,
    library_path: Option<String>,
    manifest_path: Option<String>,
    target_mount: Option<String>,
}

pub(super) fn restore(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: RestorePayload = parse_payload(payload)?;
    let (_, target) = load_snapshot(system, request.seq)?;
    let current = system.current_snapshot()?;
    let current_map: BTreeMap<String, PluginSnapshot> = current
        .plugins
        .iter()
        .cloned()
        .map(|plugin| (plugin.plugin_id.clone(), plugin))
        .collect();
    let target_map: BTreeMap<String, PluginSnapshot> = target
        .plugins
        .iter()
        .cloned()
        .map(|plugin| (plugin.plugin_id.clone(), plugin))
        .collect();
    let loaded_ids: BTreeSet<String> = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .into_iter()
        .map(|generation| generation.plugin_id)
        .collect();

    let mut actions = Vec::new();
    let mut ids: BTreeSet<String> = current_map.keys().cloned().collect();
    ids.extend(target_map.keys().cloned());
    for plugin_id in ids {
        if RESERVED_IDS.contains(&plugin_id.as_str()) {
            continue;
        }
        if system
            .plugins
            .get(&plugin_id)
            .map(|record| record.trust_class == "system")
            .unwrap_or(false)
        {
            // System plugins (and their trust class) are never rewound by an
            // ordinary snapshot restore; they require explicit admission.
            continue;
        }
        let current_record = system.plugins.get(&plugin_id).cloned();
        let target_plugin = target_map.get(&plugin_id);
        let current_plugin = current_map.get(&plugin_id);
        let target_enabled = target_plugin
            .map(|plugin| plugin.enabled && plugin.state != "missing" && plugin.state != "unloaded")
            .unwrap_or(false);
        let is_loaded = loaded_ids.contains(&plugin_id);
        let currently_enabled = current_record
            .as_ref()
            .map(|record| record.enabled)
            .unwrap_or(false);
        if target_enabled {
            let Some(target_plugin) = target_plugin else {
                continue;
            };
            if current_record.is_none() {
                return Err(format!(
                    "snapshot restore cannot recreate unknown plugin record {plugin_id}"
                ));
            }
            let record = current_record.unwrap();
            let target_mount = effective_mount(target_plugin);
            let target_library = if target_plugin.library_path.is_empty() {
                None
            } else {
                Some(target_plugin.library_path.clone())
            };
            let target_manifest = if target_plugin.manifest_path.is_empty() {
                None
            } else {
                Some(target_plugin.manifest_path.clone())
            };
            if !currently_enabled || !is_loaded {
                actions.push(RestoreAction {
                    plugin_id: plugin_id.clone(),
                    action: "enable".into(),
                    detail: "plugin was disabled or unloaded in current state".into(),
                    library_path: target_library,
                    manifest_path: target_manifest,
                    target_mount,
                });
            } else {
                let mut reasons = Vec::new();
                if target_plugin.version != record.version {
                    reasons.push(format!(
                        "version {} -> {}",
                        record.version, target_plugin.version
                    ));
                }
                if !target_plugin.artifact_hash.is_empty()
                    && !record.artifact_hash.is_empty()
                    && target_plugin.artifact_hash != record.artifact_hash
                {
                    reasons.push("artifact hash changed".into());
                }
                if effective_mount(target_plugin).as_deref() != record.mount.as_deref() {
                    reasons.push(format!(
                        "mount {:?} -> {:?}",
                        record.mount,
                        effective_mount(target_plugin)
                    ));
                }
                if reasons.is_empty() && current_plugin.is_some() {
                    actions.push(RestoreAction {
                        plugin_id: plugin_id.clone(),
                        action: "unchanged".into(),
                        detail: String::new(),
                        library_path: None,
                        manifest_path: None,
                        target_mount: None,
                    });
                } else {
                    actions.push(RestoreAction {
                        plugin_id: plugin_id.clone(),
                        action: "reload".into(),
                        detail: reasons.join(", "),
                        library_path: target_library,
                        manifest_path: target_manifest,
                        target_mount,
                    });
                }
            }
        } else if currently_enabled || is_loaded {
            actions.push(RestoreAction {
                plugin_id: plugin_id.clone(),
                action: "disable".into(),
                detail: target_plugin
                    .map(|plugin| format!("state={} enabled={}", plugin.state, plugin.enabled))
                    .unwrap_or_else(|| "absent from target snapshot".into()),
                library_path: None,
                manifest_path: None,
                target_mount: None,
            });
        }
    }

    let desired_permissions = desired_permissions(system, &target_map);
    let current_permissions = system.runtime.permissions();
    let grant_changes = grant_diff(&current_permissions, &desired_permissions);
    let plan_json = json!({
        "seq": request.seq,
        "dry_run": request.dry_run,
        "actions": actions.iter().map(|action| json!({
            "plugin_id": action.plugin_id,
            "action": action.action,
            "detail": action.detail,
            "target_mount": action.target_mount
        })).collect::<Vec<_>>(),
        "grants": grant_changes
    });
    if request.dry_run {
        return to_json(&json!({
            "replay": true,
            "dry_run": true,
            "plan": plan_json,
            "executed": false
        }));
    }

    for action in &actions {
        match action.action.as_str() {
            "disable" => {
                let request = json!({"plugin_id": action.plugin_id, "force": false});
                let _ = super::set_enabled(
                    system,
                    actor,
                    &serde_json::to_vec(&request).map_err(|e| e.to_string())?,
                    false,
                    "disable",
                )?;
            }
            "enable" => {
                if let Some(record) = system.plugins.get_mut(&action.plugin_id) {
                    record.mount = action.target_mount.clone();
                }
                let request = json!({"plugin_id": action.plugin_id, "force": false});
                let _ = super::set_enabled(
                    system,
                    actor,
                    &serde_json::to_vec(&request).map_err(|e| e.to_string())?,
                    true,
                    "enable",
                )?;
                if let (Some(library), Some(manifest)) =
                    (&action.library_path, &action.manifest_path)
                {
                    let needs_version_restore = system
                        .plugins
                        .get(&action.plugin_id)
                        .map(|record| {
                            record.library_path != *library || record.manifest_path != *manifest
                        })
                        .unwrap_or(false);
                    if needs_version_restore {
                        super::reload_plugin_record(
                            system,
                            &action.plugin_id,
                            Some(library),
                            Some(manifest),
                            None,
                            actor,
                            "restore",
                        )?;
                    }
                }
            }
            "reload" => {
                if let Some(record) = system.plugins.get_mut(&action.plugin_id) {
                    record.mount = action.target_mount.clone();
                }
                super::reload_plugin_record(
                    system,
                    &action.plugin_id,
                    action.library_path.as_deref(),
                    action.manifest_path.as_deref(),
                    None,
                    actor,
                    "restore",
                )?;
            }
            _ => {}
        }
    }

    system.runtime.replace_permissions(desired_permissions);
    system.recompute_inherited_permissions();
    system.sync_grants()?;
    system.sync_plugin_mounts();
    system.write_snapshot(&format!("restore:{}", request.seq))?;
    system.audit(
        actor,
        "snapshot.restore",
        &format!("snapshot:{}", request.seq),
        "ok",
        &format!("actions={}", actions.len()),
    );
    to_json(&json!({
        "replay": false,
        "dry_run": false,
        "plan": plan_json,
        "executed": true,
        "snapshot_reason": format!("restore:{}", request.seq)
    }))
}

fn effective_mount(plugin: &PluginSnapshot) -> Option<String> {
    if plugin.declared_mount.is_some() {
        Some(plugin.path.clone())
    } else {
        plugin.declared_mount.clone()
    }
}

fn desired_permissions(
    system: &HostSystem,
    target_map: &BTreeMap<String, PluginSnapshot>,
) -> PermissionStore {
    let mut next = system.runtime.permissions();
    let keys: Vec<String> = next.grants.keys().cloned().collect();
    for key in keys {
        let system_plugin = system
            .plugins
            .get(&key)
            .map(|record| record.trust_class == "system")
            .unwrap_or(false);
        // Snapshot restore only rewinds ordinary plugins. System plugin
        // grants and trust stay under explicit admission/control paths.
        if !RESERVED_IDS.contains(&key.as_str()) && !system_plugin {
            next.grants.remove(&key);
        }
    }
    for (plugin_id, snapshot) in target_map {
        if RESERVED_IDS.contains(&plugin_id.as_str()) {
            continue;
        }
        let caller_system = system
            .plugins
            .get(plugin_id)
            .map(|record| record.trust_class == "system")
            .unwrap_or(false);
        if caller_system {
            continue;
        }
        for service in &snapshot.grants {
            if clevis_rpc::canonical_grant_path(service).is_some() {
                next.grant(plugin_id.clone(), service.clone());
            }
        }
    }
    next
}

fn grant_diff(current: &PermissionStore, desired: &PermissionStore) -> Vec<serde_json::Value> {
    let mut ids: BTreeSet<String> = current.grants.keys().cloned().collect();
    ids.extend(desired.grants.keys().cloned());
    let mut changes = Vec::new();
    for plugin_id in ids {
        if RESERVED_IDS.contains(&plugin_id.as_str()) {
            continue;
        }
        let before: BTreeSet<String> = current
            .grants
            .get(&plugin_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let after: BTreeSet<String> = desired
            .grants
            .get(&plugin_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let added: Vec<&String> = after.difference(&before).collect();
        let removed: Vec<&String> = before.difference(&after).collect();
        if !added.is_empty() || !removed.is_empty() {
            changes.push(json!({
                "plugin_id": plugin_id,
                "added": added,
                "removed": removed
            }));
        }
    }
    changes
}
