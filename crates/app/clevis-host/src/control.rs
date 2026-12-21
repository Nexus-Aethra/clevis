mod history;
mod install;

use crate::adapter::{invoke_typed, PathRecord, ScopePolicyRecord, ADMIN_SERVICE};
use crate::system::{build_plugin_spec, is_system_manifest, now_ms, HostSystem};
use clevis_manifest::{is_path_within, normalize_path, Manifest};
use clevis_rpc::{
    canonical_grant_path, grant_touches_system, is_system_path, ReloadReport, ReloadRequest,
    RpcRequest, ScopePolicyInfo, RPC_VERSION, SYSTEM_ROOT, TRUST_ORDINARY, TRUST_SYSTEM,
};
use clevis_trust::{artifact_hash_hex, hex_decode, hex_encode, verify_library, TrustStore};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

const RESERVED_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb"];

pub fn handle(
    system: &mut HostSystem,
    actor: &str,
    method: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    match method {
        "snapshot.current" => {
            let snapshot = system.current_snapshot()?;
            to_json(&snapshot)
        }
        "status" => {
            let status = system.runtime.status().map_err(|e| e.to_string())?;
            to_json(&status)
        }
        "plugin.reload" => reload(system, actor, payload),
        "plugin.rollback" => rollback(system, actor, payload),
        "plugin.unload" => set_enabled(system, actor, payload, false, "unload"),
        "plugin.disable" => set_enabled(system, actor, payload, false, "disable"),
        "plugin.enable" => set_enabled(system, actor, payload, true, "enable"),
        "plugin.admit" => admit(system, actor, payload),
        "plugin.install" => install::install(system, actor, payload, false),
        "plugin.update" => install::install(system, actor, payload, true),
        "scope.list" => scope_list(system),
        "scope.get" => scope_get(system, payload),
        "scope.set" => scope_set(system, actor, payload),
        "scope.remove" => scope_remove(system, actor, payload),
        "snapshot.list" => history::list(system, payload),
        "snapshot.get" => history::get(system, payload),
        "snapshot.diff" => history::diff(system, payload),
        "snapshot.restore" => history::restore(system, actor, payload),
        "config.get" => config_get(system, payload),
        "config.set" => config_set(system, actor, payload),
        "config.reload" => config_reload(system, actor),
        "audit.list" => audit_list(system, payload),
        "call" => call(system, payload),
        "migrate.status" => migrate_status(system),
        "trust.verify" => trust_verify(system, payload),
        "backend.list" => to_json(&json!({
            "token_version": clevis_core::CAPABILITY_TOKEN_VERSION,
            "backends": clevis_core::plugin_backends()
        })),
        "grant" => grant(system, actor, payload),
        "revoke" => revoke(system, actor, payload),
        _ => Err(format!("unknown host control method: {method}")),
    }
}

fn parse_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, String> {
    if payload.is_empty() {
        serde_json::from_slice(b"{}").map_err(|e| format!("parse request: {e}"))
    } else {
        serde_json::from_slice(payload).map_err(|e| format!("parse request: {e}"))
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|e| format!("encode response: {e}"))
}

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

fn reload(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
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
        && !library_abs.starts_with(system.config.plugin_dir.join("system"))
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

fn rollback(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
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

fn paths_from_generation(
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

fn set_enabled(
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
                && !library_abs.starts_with(system.config.plugin_dir.join("system"))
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

#[derive(Debug, Deserialize)]
struct ConfigGetPayload {
    plugin_id: String,
}

fn config_get(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ConfigGetPayload = parse_payload(payload)?;
    let bytes = system
        .state_store
        .get_config(&request.plugin_id)
        .map_err(|e| format!("read config {}: {e}", request.plugin_id))?;
    let (found, hex, text) = match bytes {
        Some(bytes) => (
            true,
            hex_encode(&bytes),
            String::from_utf8_lossy(&bytes).into_owned(),
        ),
        None => (false, String::new(), String::new()),
    };
    to_json(&json!({
        "plugin_id": request.plugin_id,
        "found": found,
        "config": text,
        "hex": hex
    }))
}

#[derive(Debug, Deserialize)]
struct ConfigSetPayload {
    plugin_id: String,
    #[serde(default)]
    config: Option<String>,
    #[serde(default)]
    hex: Option<String>,
    #[serde(default = "default_true")]
    reload: bool,
}

fn default_true() -> bool {
    true
}

fn config_set(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ConfigSetPayload = parse_payload(payload)?;
    if RESERVED_IDS.contains(&request.plugin_id.as_str()) {
        return Err(format!(
            "system plugin {} config is derived from bootstrap",
            request.plugin_id
        ));
    }
    let record = system
        .plugins
        .get(&request.plugin_id)
        .cloned()
        .ok_or_else(|| format!("plugin not found: {}", request.plugin_id))?;
    if record.trust_class == TRUST_SYSTEM {
        return Err(format!(
            "system plugin {} config is derived from bootstrap",
            request.plugin_id
        ));
    }
    let bytes = match (request.config, request.hex) {
        (Some(text), _) => text.into_bytes(),
        (None, Some(hex)) => hex_decode(&hex).map_err(|e| format!("invalid config hex: {e}"))?,
        (None, None) => return Err("config.set requires config or hex".into()),
    };
    if bytes.is_empty() {
        return Err("plugin config must not be empty".into());
    }
    let loaded = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .iter()
        .any(|generation| generation.plugin_id == request.plugin_id);
    let applied = request.reload && loaded && record.enabled;
    let mut report_json = json!(null);
    if applied {
        let report = reload_plugin_record(
            system,
            &request.plugin_id,
            None,
            None,
            Some(bytes.clone()),
            actor,
            "config",
        )?;
        report_json = json!(report);
    } else {
        system
            .state_store
            .set_config(&request.plugin_id, &bytes)
            .map_err(|e| format!("persist config {}: {e}", request.plugin_id))?;
        system.write_snapshot("config")?;
        system.audit(actor, "config.set", &request.plugin_id, "ok", "saved only");
    }
    to_json(&json!({
        "plugin_id": request.plugin_id,
        "saved": true,
        "applied": applied,
        "reload": report_json
    }))
}

fn config_reload(system: &mut HostSystem, actor: &str) -> Result<Vec<u8>, String> {
    let next = system.config.reload_mutable()?;
    let next_trust = match &next.trusted_keys {
        Some(path) if path.exists() => {
            TrustStore::load_path(path).map_err(|e| format!("load trusted_keys: {e}"))?
        }
        Some(path) => return Err(format!("trusted_keys path not found: {}", path.display())),
        None => TrustStore::default(),
    };
    system.trust_store = next_trust;
    system.config.trust_policy = next.trust_policy;
    system.config.trusted_keys = next.trusted_keys;
    system.config.retire_delay_ms = next.retire_delay_ms;
    system.config.drain_timeout_ms = next.drain_timeout_ms;
    system.config.default_concurrency = next.default_concurrency;
    system.audit(actor, "config.reload", "host", "ok", "config file reloaded");
    to_json(&json!({
        "reloaded": true,
        "trust_policy": system.config.trust_policy.as_str(),
        "trusted_keys": system.config.trusted_keys.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "trusted_key_count": system.trust_store.keys.len(),
        "retire_delay_ms": system.config.retire_delay_ms,
        "drain_timeout_ms": system.config.drain_timeout_ms,
        "default_concurrency": system.config.default_concurrency
    }))
}

#[derive(Debug, Deserialize)]
struct AuditListPayload {
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    plugin_id: Option<String>,
    #[serde(default)]
    action: Option<String>,
}

fn default_limit() -> u32 {
    50
}

fn audit_list(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: AuditListPayload = parse_payload(payload)?;
    let events = system
        .control
        .list_audit(request.limit, request.plugin_id, request.action)
        .map_err(|e| format!("list audit: {e}"))?;
    to_json(&json!({"events": events}))
}

#[derive(Debug, Deserialize)]
struct CallPayload {
    service: String,
    method: String,
    #[serde(default)]
    payload: Option<String>,
    #[serde(default)]
    payload_hex: Option<String>,
    #[serde(default = "default_caller")]
    caller: String,
}

fn default_caller() -> String {
    "cli".into()
}

fn call(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: CallPayload = parse_payload(payload)?;
    let bytes = match (request.payload, request.payload_hex) {
        (Some(text), _) => text.into_bytes(),
        (None, Some(hex)) => hex_decode(&hex).map_err(|e| format!("invalid payload hex: {e}"))?,
        (None, None) => Vec::new(),
    };
    let response = system
        .runtime
        .invoke(
            &request.caller,
            RpcRequest {
                version: RPC_VERSION,
                id: 1,
                service: request.service,
                method: request.method,
                payload: bytes,
            },
        )
        .map_err(|e| e.to_string())?;
    if !response.ok {
        let error = response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "rpc failed".into());
        return Err(error);
    }
    to_json(&json!({
        "ok": true,
        "bytes": response.payload.len(),
        "payload": String::from_utf8_lossy(&response.payload),
        "payload_hex": hex_encode(&response.payload)
    }))
}

#[derive(Debug, Serialize, Deserialize)]
struct SchemaStatusRequest {}

#[derive(Debug, Serialize, Deserialize)]
struct SchemaStatusResponse {
    current_version: u32,
    latest_version: u32,
    pending: Vec<u32>,
}

fn migrate_status(system: &HostSystem) -> Result<Vec<u8>, String> {
    let schema: SchemaStatusResponse = invoke_typed(
        &system.runtime,
        "host",
        ADMIN_SERVICE,
        "schema",
        &SchemaStatusRequest {},
    )?;
    let status = system.runtime.status().map_err(|e| e.to_string())?;
    let mut plugins = Vec::new();
    let mut ids: Vec<String> = system.plugins.keys().cloned().collect();
    ids.sort();
    for plugin_id in ids {
        let record = &system.plugins[&plugin_id];
        let runtime_schema = status
            .current
            .iter()
            .find(|generation| generation.plugin_id == plugin_id)
            .map(|generation| generation.state_schema)
            .unwrap_or(0);
        plugins.push(json!({
            "plugin_id": plugin_id,
            "record_state_schema": record.state_schema,
            "runtime_state_schema": runtime_schema
        }));
    }
    to_json(&json!({
        "sql": {
            "current_version": schema.current_version,
            "latest_version": schema.latest_version,
            "pending": schema.pending
        },
        "plugins": plugins
    }))
}

#[derive(Debug, Deserialize)]
struct TrustVerifyPayload {
    plugin_id: String,
}

fn trust_verify(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: TrustVerifyPayload = parse_payload(payload)?;
    let record = system
        .plugins
        .get(&request.plugin_id)
        .ok_or_else(|| format!("plugin not found: {}", request.plugin_id))?;
    let manifest = system
        .manifests
        .get(&request.plugin_id)
        .ok_or_else(|| format!("manifest not loaded for {}", request.plugin_id))?;
    let library =
        crate::system::resolve_plugin_path(&system.config.plugin_dir, &record.library_path);
    let report = verify_library(
        &library,
        manifest,
        &system.trust_store,
        system.config.trust_policy,
        record.trust_class == TRUST_SYSTEM,
    )
    .map_err(|e| e.to_string())?;
    to_json(&json!({
        "plugin_id": request.plugin_id,
        "signed": report.signed,
        "verified": report.verified,
        "signer": report.signer,
        "artifact_hash": report.artifact_hash,
        "interface_hash": report.interface_hash,
        "trust_policy": system.config.trust_policy.as_str(),
        "trust_class": record.trust_class
    }))
}

#[derive(Debug, Deserialize)]
struct PermissionPayload {
    plugin_id: String,
    service: String,
}

pub(crate) fn validate_grant_for_plugin(
    system: &HostSystem,
    plugin_id: &str,
    service: &str,
) -> Result<String, String> {
    let normalized = canonical_grant_path(service)
        .ok_or_else(|| format!("invalid service grant path: {service}"))?;
    let internal = matches!(plugin_id, "host" | "cli" | "cli-control");
    let system_plugin = system
        .plugins
        .get(plugin_id)
        .map(|record| record.trust_class == TRUST_SYSTEM)
        .unwrap_or(false);
    if !internal && !system_plugin && grant_touches_system(&normalized) {
        return Err(format!(
            "PERMISSION_DENIED: system service {normalized} cannot be granted to {plugin_id}"
        ));
    }
    Ok(normalized)
}

fn grant(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: PermissionPayload = parse_payload(payload)?;
    let service = match validate_grant_for_plugin(system, &request.plugin_id, &request.service) {
        Ok(service) => service,
        Err(error) => {
            system.audit(actor, "grant", &request.plugin_id, "denied", &error);
            return Err(error);
        }
    };
    system
        .runtime
        .grant(request.plugin_id.clone(), service.clone());
    system.sync_grants()?;
    system.write_snapshot("grant")?;
    let effective = system.runtime.allows(&request.plugin_id, &service);
    system.audit(actor, "grant", &request.plugin_id, "ok", &service);
    to_json(&json!({
        "ok": true,
        "plugin_id": request.plugin_id,
        "service": service,
        "effective": effective
    }))
}

fn revoke(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: PermissionPayload = parse_payload(payload)?;
    let service = canonical_grant_path(&request.service)
        .ok_or_else(|| format!("invalid service grant path: {}", request.service))?;
    let removed = system.runtime.revoke(&request.plugin_id, &service);
    system.sync_grants()?;
    system.write_snapshot("revoke")?;
    let effective = system.runtime.allows(&request.plugin_id, &service);
    system.audit(
        actor,
        "revoke",
        &request.plugin_id,
        "ok",
        &format!("{service} removed={removed} effective={effective}"),
    );
    to_json(&json!({
        "ok": true,
        "plugin_id": request.plugin_id,
        "service": service,
        "removed": removed,
        "effective": effective
    }))
}

#[derive(Debug, Deserialize)]
struct ScopePayload {
    scope: String,
}

#[derive(Debug, Deserialize)]
struct ScopeSetPayload {
    scope: String,
    #[serde(default)]
    required_trust: Option<String>,
    #[serde(default)]
    default_grants: Vec<String>,
}

fn scope_list(system: &HostSystem) -> Result<Vec<u8>, String> {
    let mut policies: Vec<ScopePolicyInfo> = system.scope_policies.values().cloned().collect();
    policies.sort_by(|left, right| left.scope.cmp(&right.scope));
    to_json(&json!({"policies": policies}))
}

fn scope_get(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ScopePayload = parse_payload(payload)?;
    let scope = canonical_grant_path(&request.scope)
        .ok_or_else(|| format!("invalid scope path: {}", request.scope))?;
    let policy = system
        .scope_policies
        .get(&scope)
        .cloned()
        .ok_or_else(|| format!("scope policy not found: {scope}"))?;
    to_json(&policy)
}

fn validate_scope_grant(scope: &str, required_trust: &str, grant: &str) -> Result<String, String> {
    let normalized = canonical_grant_path(grant)
        .ok_or_else(|| format!("invalid default grant path: {grant}"))?;
    if required_trust == TRUST_SYSTEM {
        if is_path_within(&normalized, "/system/cli/grant")
            || is_path_within(&normalized, "/system/cli/revoke")
        {
            return Err(format!(
                "scope {scope}: default grants cannot include control-plane mutation paths ({normalized})"
            ));
        }
    } else if grant_touches_system(&normalized) {
        return Err(format!(
            "scope {scope}: ordinary scopes cannot grant system services ({normalized})"
        ));
    }
    Ok(normalized)
}

fn scope_set(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ScopeSetPayload = parse_payload(payload)?;
    let scope = canonical_grant_path(&request.scope)
        .ok_or_else(|| format!("invalid scope path: {}", request.scope))?;
    let required_trust = if scope_is_system(&scope) {
        TRUST_SYSTEM
    } else {
        TRUST_ORDINARY
    };
    if let Some(requested) = &request.required_trust {
        if requested != required_trust {
            return Err(format!(
                "scope {scope}: required_trust must be {required_trust}, got {requested}"
            ));
        }
    }
    let scope_exists = scope == SYSTEM_ROOT
        || system.plugins.values().any(|record| {
            record
                .mount
                .as_deref()
                .and_then(normalize_path)
                .map(|mount| is_path_within(&scope, &mount))
                .unwrap_or(false)
        });
    if !scope_exists {
        return Err(format!(
            "scope {scope} does not match any current aggregate node; mount a plugin under it first"
        ));
    }
    if required_trust == TRUST_SYSTEM {
        if let Some(record) = system.plugins.values().find(|record| {
            record.trust_class != TRUST_SYSTEM
                && record
                    .mount
                    .as_deref()
                    .and_then(normalize_path)
                    .map(|mount| is_path_within(&scope, &mount))
                    .unwrap_or(false)
        }) {
            return Err(format!(
                "scope {scope} requires system trust but contains ordinary plugin {}",
                record.plugin_id
            ));
        }
    }
    let mut default_grants = Vec::new();
    for grant in &request.default_grants {
        let normalized = validate_scope_grant(&scope, required_trust, grant)?;
        if !default_grants.contains(&normalized) {
            default_grants.push(normalized);
        }
    }
    default_grants.sort();
    let policy = ScopePolicyInfo {
        scope: scope.clone(),
        required_trust: required_trust.into(),
        default_grants,
        updated_at: now_ms(),
    };
    let previous = system.scope_policies.insert(scope.clone(), policy.clone());
    if let Err(error) = system.control.put_scope_policy(&ScopePolicyRecord {
        scope: policy.scope.clone(),
        required_trust: policy.required_trust.clone(),
        default_grants: policy.default_grants.clone(),
        updated_at: policy.updated_at,
    }) {
        match previous {
            Some(previous) => {
                system.scope_policies.insert(scope, previous);
            }
            None => {
                system.scope_policies.remove(&scope);
            }
        }
        return Err(format!("persist scope policy: {error}"));
    }
    system.recompute_inherited_permissions();
    system.write_snapshot("scope")?;
    system.audit(
        actor,
        "scope.set",
        &scope,
        "ok",
        &format!(
            "required_trust={} default_grants={}",
            policy.required_trust,
            policy.default_grants.join(",")
        ),
    );
    to_json(&json!({"ok": true, "policy": policy}))
}

fn scope_remove(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ScopePayload = parse_payload(payload)?;
    let scope = canonical_grant_path(&request.scope)
        .ok_or_else(|| format!("invalid scope path: {}", request.scope))?;
    if scope == SYSTEM_ROOT {
        return Err("the /system scope policy cannot be removed".into());
    }
    let Some(previous) = system.scope_policies.remove(&scope) else {
        return Err(format!("scope policy not found: {scope}"));
    };
    if let Err(error) = system.control.delete_scope_policy(&scope) {
        system.scope_policies.insert(scope, previous);
        return Err(format!("delete scope policy: {error}"));
    }
    system.recompute_inherited_permissions();
    system.write_snapshot("scope")?;
    system.audit(actor, "scope.remove", &scope, "ok", "removed");
    to_json(&json!({"ok": true, "scope": scope, "removed": true}))
}

fn scope_is_system(scope: &str) -> bool {
    is_system_path(scope)
}

#[derive(Debug, Deserialize)]
struct AdmitPayload {
    plugin_id: String,
    mount: String,
    #[serde(default)]
    library_path: Option<String>,
    #[serde(default)]
    manifest_path: Option<String>,
}

fn admit(system: &mut HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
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
    let host_system_source = library_abs.starts_with(system.config.plugin_dir.join("system"));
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

fn resolve_override_path(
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

fn rollback_failed_admit(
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
