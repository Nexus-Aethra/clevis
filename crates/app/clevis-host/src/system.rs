mod discovery;
mod snapshot;

use discovery::{discover_plugins, resolve_cli_path};
pub(crate) use discovery::{
    find_single_library, path_for_record, path_records, resolve_plugin_path,
};
use snapshot::build_snapshot;
pub(crate) use snapshot::now_ms;

use crate::adapter::{
    ControlPlaneClient, GrantRecord, PathRecord, PluginRecord, PluginStateStore, ScopePolicyRecord,
};
use crate::config::HostConfig;
use clevis_core::{PermissionStore, PluginSpec, Runtime};
use clevis_manifest::{is_path_within, normalize_path, Manifest};
use clevis_rpc::{
    is_system_path, ControlSnapshot, RpcRequest, ScopePolicyInfo, TRUST_ORDINARY, TRUST_SYSTEM,
};
use clevis_trust::{artifact_hash_hex, verify_library, TrustStore};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const SYSTEM_PLUGIN_REL: &str = "system/nexusdb";
const RESERVED_PERMISSION_IDS: &[&str] = &["host", "cli", "cli-control"];

pub struct HostSystem {
    pub config: HostConfig,
    pub runtime: Arc<Runtime>,
    pub control: Arc<ControlPlaneClient>,
    pub state_store: Arc<PluginStateStore>,
    pub plugins: HashMap<String, PluginRecord>,
    pub manifests: HashMap<String, Manifest>,
    pub trust_store: TrustStore,
    pub pending_plugins: Vec<String>,
    pub scope_policies: HashMap<String, ScopePolicyInfo>,
}

pub(super) struct DiscoveredPlugin {
    pub(super) record: PluginRecord,
    pub(super) manifest: Manifest,
    pub(super) library_abs: PathBuf,
}

impl HostSystem {
    pub fn start(config: HostConfig) -> Result<Self, String> {
        let trust_store = load_trust_store(&config)?;
        let bootstrap = bootstrap_permissions();
        let state_store = Arc::new(PluginStateStore::default());
        let control = Arc::new(ControlPlaneClient::default());
        let runtime = Arc::new(
            Runtime::with_policy(
                bootstrap.clone(),
                Duration::from_millis(config.retire_delay_ms),
                Duration::from_millis(config.drain_timeout_ms),
            )
            .with_state_store(state_store.clone()),
        );
        state_store.bind(&runtime);
        control.bind(&runtime);

        // 1. Load the system nexusdb plugin first, before DB-backed control data.
        let system_dir = config.plugin_dir.join(SYSTEM_PLUGIN_REL);
        let system_manifest_path = system_dir.join("plugin.clevis");
        let system_manifest = Manifest::load(&system_manifest_path)
            .map_err(|e| format!("load {}: {e}", system_manifest_path.display()))?;
        let system_id = system_manifest.plugin.id.clone();
        let system_library = find_single_library(&system_dir)?;
        verify_library(
            &system_library,
            &system_manifest,
            &trust_store,
            config.trust_policy,
            true,
        )
        .map_err(|e| format!("trust check system plugin {system_id}: {e}"))?;
        let system_config = serde_json::json!({
            "data_dir": config.data_dir.to_string_lossy(),
            "shards": config.db_shards,
        })
        .to_string()
        .into_bytes();
        let system_spec = build_plugin_spec(
            &system_manifest,
            system_manifest.plugin.mount.as_deref(),
            None,
            1,
            true,
        );
        runtime
            .load_plugin(&system_library, system_spec, &system_config)
            .map_err(|e| format!("load system plugin {system_id}: {e}"))?;

        // 2. Discover packages, merge persisted records and build effective mounts.
        let discovered = discover_plugins(&config.plugin_dir)?;
        if !discovered
            .iter()
            .any(|item| item.record.plugin_id == system_id)
        {
            return Err(format!(
                "system plugin {system_id} was not discovered under {}",
                config.plugin_dir.display()
            ));
        }
        let existing = control
            .load()
            .map_err(|e| format!("load control plane: {e}"))?;
        let mut scope_policies: HashMap<String, ScopePolicyInfo> = HashMap::new();
        for policy in control
            .load_scope_policies()
            .map_err(|e| format!("load scope policies: {e}"))?
        {
            scope_policies.insert(
                policy.scope.clone(),
                ScopePolicyInfo {
                    scope: policy.scope,
                    required_trust: policy.required_trust,
                    default_grants: policy.default_grants,
                    updated_at: policy.updated_at,
                },
            );
        }
        if !scope_policies.contains_key("/system") {
            let seed = ScopePolicyInfo {
                scope: "/system".into(),
                required_trust: TRUST_SYSTEM.into(),
                default_grants: Vec::new(),
                updated_at: now_ms(),
            };
            control
                .put_scope_policy(&ScopePolicyRecord {
                    scope: seed.scope.clone(),
                    required_trust: seed.required_trust.clone(),
                    default_grants: seed.default_grants.clone(),
                    updated_at: seed.updated_at,
                })
                .map_err(|e| format!("seed /system scope policy: {e}"))?;
            scope_policies.insert(seed.scope.clone(), seed);
        }
        let existing_plugins: HashMap<String, PluginRecord> = existing
            .plugins
            .iter()
            .cloned()
            .map(|record| (record.plugin_id.clone(), record))
            .collect();
        let mut existing_paths = existing.paths.clone();
        existing_paths.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.plugin_id.cmp(&right.plugin_id))
        });

        let mut plugins: HashMap<String, PluginRecord> = HashMap::new();
        let mut manifests: HashMap<String, Manifest> = HashMap::new();
        let mut library_paths: HashMap<String, PathBuf> = HashMap::new();
        let mut old_schemas: HashMap<String, u32> = HashMap::new();
        for item in discovered {
            let id = item.record.plugin_id.clone();
            if plugins.contains_key(&id) {
                return Err(format!(
                    "duplicate plugin id {id} discovered under {}",
                    config.plugin_dir.display()
                ));
            }
            if let Some(old) = existing_plugins.get(&id) {
                let managed = old.library_path.starts_with(".clevis-packages/")
                    || old.manifest_path.starts_with(".clevis-packages/");
                if managed {
                    let manifest_abs = resolve_plugin_path(&config.plugin_dir, &old.manifest_path);
                    let library_abs = resolve_plugin_path(&config.plugin_dir, &old.library_path);
                    if manifest_abs.is_file() && library_abs.is_file() {
                        let installed_manifest = Manifest::load(&manifest_abs)
                            .map_err(|e| format!("load {}: {e}", manifest_abs.display()))?;
                        if installed_manifest.plugin.id != id {
                            return Err(format!(
                                "installed manifest id {} does not match {id}",
                                installed_manifest.plugin.id
                            ));
                        }
                        old_schemas.insert(id.clone(), old.state_schema.max(1));
                        let mut record = old.clone();
                        record.declared_mount = installed_manifest.plugin.mount.clone();
                        plugins.insert(id.clone(), record);
                        manifests.insert(id.clone(), installed_manifest);
                        library_paths.insert(id.clone(), library_abs);
                        continue;
                    }
                }
            }
            let mut record = item.record;
            let manifest = item.manifest;
            let source_system = record.trust_class == TRUST_SYSTEM;
            if let Some(old) = existing_plugins.get(&id) {
                if old.state_schema > 0 {
                    old_schemas.insert(id.clone(), old.state_schema);
                }
                record.enabled = old.enabled;
                record.auto_load = old.auto_load;
                if !source_system && old.trust_class == TRUST_SYSTEM {
                    if old.artifact_hash.is_empty() || old.artifact_hash != record.artifact_hash {
                        return Err(format!(
                            "system plugin {id} artifact hash changed; explicit re-admission required"
                        ));
                    }
                    record.trust_class = TRUST_SYSTEM.into();
                }
                if source_system {
                    record.mount = manifest.plugin.mount.clone();
                } else {
                    record.mount = old.mount.clone();
                }
            } else {
                old_schemas.insert(id.clone(), 1);
            }
            if record.trust_class != TRUST_SYSTEM && is_system_manifest(&manifest) {
                return Err(format!(
                    "ordinary plugin {id} declares a system mount; system admission is required"
                ));
            }
            record.declared_mount = manifest.plugin.mount.clone();
            plugins.insert(id.clone(), record);
            manifests.insert(id.clone(), manifest);
            library_paths.insert(id, item.library_abs);
        }

        for old in existing_plugins.values() {
            if plugins.contains_key(&old.plugin_id) {
                continue;
            }
            let managed = old.library_path.starts_with(".clevis-packages/")
                || old.manifest_path.starts_with(".clevis-packages/");
            let manifest_abs = resolve_plugin_path(&config.plugin_dir, &old.manifest_path);
            let library_abs = resolve_plugin_path(&config.plugin_dir, &old.library_path);
            if managed && manifest_abs.is_file() && library_abs.is_file() {
                let manifest = Manifest::load(&manifest_abs)
                    .map_err(|e| format!("load {}: {e}", manifest_abs.display()))?;
                if manifest.plugin.id != old.plugin_id {
                    return Err(format!(
                        "installed manifest id {} does not match {}",
                        manifest.plugin.id, old.plugin_id
                    ));
                }
                if old.trust_class != TRUST_SYSTEM && is_system_manifest(&manifest) {
                    return Err(format!(
                        "ordinary plugin {} declares a system mount; system admission is required",
                        old.plugin_id
                    ));
                }
                old_schemas.insert(old.plugin_id.clone(), old.state_schema.max(1));
                let mut record = old.clone();
                record.declared_mount = manifest.plugin.mount.clone();
                plugins.insert(old.plugin_id.clone(), record);
                manifests.insert(old.plugin_id.clone(), manifest);
                library_paths.insert(old.plugin_id.clone(), library_abs);
            } else {
                control
                    .delete_plugin(&old.plugin_id)
                    .map_err(|e| format!("delete stale plugin {}: {e}", old.plugin_id))?;
            }
        }

        let all_paths = compute_paths(&plugins, &manifests)?;

        // 3. Apply DB grants on top of in-memory bootstrap grants.
        let mut effective = bootstrap.clone();
        for grant in &existing.grants {
            if RESERVED_PERMISSION_IDS.contains(&grant.plugin_id.as_str()) {
                continue;
            }
            let caller_system = plugins
                .get(&grant.plugin_id)
                .map(|record| record.trust_class == TRUST_SYSTEM)
                .unwrap_or(false);
            for service in &grant.services {
                if is_system_path(service) && !caller_system {
                    continue;
                }
                effective.grant(grant.plugin_id.clone(), service.clone());
            }
        }
        runtime.replace_permissions(effective);

        // 4. Load enabled plugins in dependency order, cli-control first.
        let enabled: HashSet<String> = plugins
            .iter()
            .filter(|(plugin_id, record)| {
                plugin_id.as_str() != system_id && record.enabled && record.auto_load
            })
            .map(|(plugin_id, _)| plugin_id.clone())
            .collect();
        let (load_order, pending) = dependency_order(&enabled, &plugins, &manifests)?;

        for plugin_id in &load_order {
            let record = plugins
                .get(plugin_id)
                .ok_or_else(|| format!("missing plugin record {plugin_id}"))?
                .clone();
            let manifest = manifests
                .get(plugin_id)
                .ok_or_else(|| format!("missing manifest for {plugin_id}"))?
                .clone();
            let library = resolve_plugin_path(&config.plugin_dir, &record.library_path);
            let system = record.trust_class == TRUST_SYSTEM;
            let host_system_source = library.starts_with(config.plugin_dir.join("system"));
            if system {
                let actual_hash = artifact_hash_hex(&library)
                    .map_err(|e| format!("hash system plugin {plugin_id}: {e}"))?;
                if record.artifact_hash.is_empty() || record.artifact_hash != actual_hash {
                    return Err(format!(
                        "system plugin {plugin_id} artifact hash mismatch; explicit re-admission required"
                    ));
                }
            }
            let report = verify_library(
                &library,
                &manifest,
                &trust_store,
                config.trust_policy,
                system,
            )
            .map_err(|e| format!("trust check plugin {plugin_id}: {e}"))?;
            if system && !host_system_source && !(report.signed && report.verified) {
                return Err(format!(
                    "system plugin {plugin_id} requires a verified signature outside the host-managed system directory"
                ));
            }
            let spec = build_plugin_spec(
                &manifest,
                record.mount.as_deref(),
                old_schemas.get(plugin_id).copied(),
                config.default_concurrency,
                system,
            );
            runtime
                .load_plugin(&library, spec, &[])
                .map_err(|e| format!("load plugin {plugin_id}: {e}"))?;
        }
        for plugin_id in &pending {
            eprintln!("plugin {plugin_id}: pending dependency; not activated");
        }

        // 5. Persist reconciled records and paths.
        for (plugin_id, record) in &plugins {
            let changed = existing_plugins
                .get(plugin_id)
                .map(|old| old != record)
                .unwrap_or(true);
            if changed {
                control
                    .put_plugin(record)
                    .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
            }
        }
        if existing_paths != all_paths {
            control
                .replace_all_paths(&all_paths)
                .map_err(|e| format!("persist paths: {e}"))?;
        }

        let system = Self {
            config,
            runtime,
            control,
            state_store,
            plugins,
            manifests,
            trust_store,
            pending_plugins: pending.into_iter().collect(),
            scope_policies,
        };
        system.recompute_inherited_permissions();
        system.sync_plugin_mounts();
        system.write_snapshot("startup")?;
        let pending_detail = system.pending_plugins.join(",");
        system.audit("host", "startup", "host", "ok", &pending_detail);
        Ok(system)
    }

    /// Computes per-plugin grants inherited from aggregate scope policies.
    /// Explicit grants stay in `runtime.permissions()`; these live separately.
    pub fn recompute_inherited_permissions(&self) {
        let mut inherited = PermissionStore::default();
        for (plugin_id, record) in &self.plugins {
            let Some(mount) = record.mount.as_deref().and_then(normalize_path) else {
                continue;
            };
            for policy in self.scope_policies.values() {
                if !is_path_within(&policy.scope, &mount) {
                    continue;
                }
                if policy.required_trust == TRUST_SYSTEM && record.trust_class != TRUST_SYSTEM {
                    continue;
                }
                for grant in &policy.default_grants {
                    if is_system_path(grant) && record.trust_class != TRUST_SYSTEM {
                        continue;
                    }
                    inherited.grant(plugin_id.clone(), grant.clone());
                }
            }
        }
        self.runtime.replace_inherited_permissions(inherited);
    }

    pub fn current_snapshot(&self) -> Result<ControlSnapshot, String> {
        let mut snapshot = build_snapshot(
            &self.runtime,
            &self.plugins,
            &self.manifests,
            &self.scope_policies,
        )?;
        snapshot.snapshot_seq = self
            .control
            .latest_snapshot()
            .ok()
            .flatten()
            .map(|response| response.seq)
            .unwrap_or(0);
        Ok(snapshot)
    }

    pub fn write_snapshot(&self, reason: &str) -> Result<u64, String> {
        let snapshot = build_snapshot(
            &self.runtime,
            &self.plugins,
            &self.manifests,
            &self.scope_policies,
        )?;
        let payload = serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?;
        self.control
            .append_snapshot(now_ms(), reason, &payload)
            .map_err(|e| format!("append snapshot: {e}"))
    }

    pub fn audit(&self, actor: &str, action: &str, target: &str, outcome: &str, detail: &str) {
        if let Err(error) =
            self.control
                .append_audit(now_ms(), actor, action, target, outcome, detail)
        {
            eprintln!("audit append failed ({action} {target}): {error}");
        }
    }

    pub fn sync_after_control_request(&mut self, request: &RpcRequest) -> Result<(), String> {
        match (request.service.as_str(), request.method.as_str()) {
            ("/system/cli/grant", "grant") => self.sync_grants_and_snapshot("grant"),
            ("/system/cli/revoke", "revoke") => self.sync_grants_and_snapshot("revoke"),
            ("/system/cli/reload", "reload") => {
                #[derive(Deserialize)]
                struct ReloadCliRequest {
                    plugin_id: String,
                    library_path: String,
                    manifest_path: String,
                }
                let parsed: ReloadCliRequest = serde_json::from_slice(&request.payload)
                    .map_err(|e| format!("parse reload request: {e}"))?;
                self.record_reload(
                    &parsed.plugin_id,
                    &parsed.library_path,
                    &parsed.manifest_path,
                    "reload",
                )
            }
            _ => Ok(()),
        }
    }

    pub fn sync_grants_and_snapshot(&self, reason: &str) -> Result<(), String> {
        self.sync_grants()?;
        self.write_snapshot(reason)?;
        Ok(())
    }

    pub fn sync_grants(&self) -> Result<(), String> {
        let permissions = self.runtime.permissions();
        let mut grants: Vec<GrantRecord> = permissions
            .grants
            .iter()
            .filter(|(plugin_id, _)| !RESERVED_PERMISSION_IDS.contains(&plugin_id.as_str()))
            .map(|(plugin_id, services)| {
                let caller_system = self
                    .plugins
                    .get(plugin_id)
                    .map(|record| record.trust_class == TRUST_SYSTEM)
                    .unwrap_or(false);
                let mut services: Vec<String> = services
                    .iter()
                    .filter(|service| caller_system || !is_system_path(service))
                    .filter_map(|service| normalize_path(service))
                    .collect();
                services.sort();
                services.dedup();
                GrantRecord {
                    plugin_id: plugin_id.clone(),
                    services,
                }
            })
            .filter(|grant| !grant.services.is_empty())
            .collect();
        grants.sort_by(|left, right| left.plugin_id.cmp(&right.plugin_id));
        self.control
            .replace_grants(&grants)
            .map_err(|e| format!("persist grants: {e}"))?;
        Ok(())
    }

    pub fn record_reload(
        &mut self,
        plugin_id: &str,
        library_path: &str,
        manifest_path: &str,
        reason: &str,
    ) -> Result<(), String> {
        let manifest_abs = resolve_cli_path(&self.config.plugin_dir, manifest_path);
        let manifest = Manifest::load(&manifest_abs)
            .map_err(|e| format!("load {}: {e}", manifest_abs.display()))?;
        if manifest.plugin.id != plugin_id {
            return Err(format!(
                "plugin id {} does not match manifest {}",
                plugin_id, manifest.plugin.id
            ));
        }
        let library_abs = resolve_cli_path(&self.config.plugin_dir, library_path);
        let existing_record = self.plugins.get(plugin_id).cloned();
        let system = existing_record
            .as_ref()
            .map(|record| record.trust_class == TRUST_SYSTEM)
            .unwrap_or(false);
        if !system && is_system_manifest(&manifest) {
            return Err(format!(
                "plugin {plugin_id} has a system mount; explicit admission is required"
            ));
        }
        let report = verify_library(
            &library_abs,
            &manifest,
            &self.trust_store,
            self.config.trust_policy,
            system,
        )
        .map_err(|e| format!("trust check {plugin_id}: {e}"))?;
        let host_system_source = library_abs.starts_with(self.config.plugin_dir.join("system"));
        if system && !host_system_source && !(report.signed && report.verified) {
            return Err(format!(
                "system plugin {plugin_id} requires a verified signature outside the host-managed system directory"
            ));
        }
        let fallback_trust = if host_system_source {
            TRUST_SYSTEM
        } else {
            TRUST_ORDINARY
        };
        let mut record = existing_record.unwrap_or(PluginRecord {
            plugin_id: plugin_id.to_string(),
            version: manifest.plugin.version.clone(),
            mount: manifest.plugin.mount.clone(),
            manifest_path: path_for_record(&self.config.plugin_dir, &manifest_abs),
            library_path: path_for_record(&self.config.plugin_dir, &library_abs),
            enabled: true,
            auto_load: true,
            artifact_hash: String::new(),
            state_schema: manifest.plugin.state_schema,
            priority: manifest.plugin.priority,
            concurrency: manifest.plugin.concurrency as u32,
            declared_mount: manifest.plugin.mount.clone(),
            trust_class: fallback_trust.into(),
        });
        record.version = manifest.plugin.version.clone();
        record.manifest_path = path_for_record(&self.config.plugin_dir, &manifest_abs);
        record.library_path = path_for_record(&self.config.plugin_dir, &library_abs);
        record.artifact_hash = clevis_trust::artifact_hash_hex(&library_abs)
            .map_err(|e| format!("hash {}: {e}", library_abs.display()))?;
        record.state_schema = manifest.plugin.state_schema;
        record.priority = manifest.plugin.priority;
        record.concurrency = manifest.plugin.concurrency as u32;
        record.declared_mount = manifest.plugin.mount.clone();
        let paths = path_records(plugin_id, record.mount.as_deref(), &manifest);
        self.control
            .put_plugin(&record)
            .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
        self.control
            .replace_paths(plugin_id, &paths)
            .map_err(|e| format!("persist paths for {plugin_id}: {e}"))?;
        self.plugins.insert(plugin_id.to_string(), record);
        self.manifests.insert(plugin_id.to_string(), manifest);
        self.recompute_inherited_permissions();
        self.sync_plugin_mounts();
        self.write_snapshot(reason)?;
        Ok(())
    }

    pub fn sync_plugin_mounts(&self) {
        let mut mounts = HashMap::new();
        for (plugin_id, record) in &self.plugins {
            if let Some(mount) = &record.mount {
                mounts.insert(plugin_id.clone(), mount.clone());
            }
        }
        self.runtime.replace_plugin_mounts(mounts);
    }

    pub fn service_for(&self, plugin_id: &str) -> Option<String> {
        self.manifests.get(plugin_id).and_then(|manifest| {
            manifest
                .effective_services(None)
                .into_iter()
                .next()
                .map(|service| service.effective_path)
        })
    }

    pub fn manifest_path_for(&self, plugin_id: &str) -> Option<PathBuf> {
        self.plugins
            .get(plugin_id)
            .map(|record| resolve_plugin_path(&self.config.plugin_dir, &record.manifest_path))
    }
}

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
        .map(|mount| mount == "/system" || mount.starts_with("/system/"))
        .unwrap_or(false)
}

fn load_trust_store(config: &HostConfig) -> Result<TrustStore, String> {
    let Some(path) = &config.trusted_keys else {
        return Ok(TrustStore::default());
    };
    if !path.exists() {
        return Err(format!("trusted_keys path not found: {}", path.display()));
    }
    TrustStore::load_path(path).map_err(|e| format!("load trusted_keys {}: {e}", path.display()))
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

fn dependency_order(
    enabled: &HashSet<String>,
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
) -> Result<(Vec<String>, Vec<String>), String> {
    // logical interface path -> providers (plugin_id, version, priority)
    let mut providers: HashMap<String, Vec<(String, u32, u32)>> = HashMap::new();
    for plugin_id in enabled {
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

fn visit_dependency(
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
