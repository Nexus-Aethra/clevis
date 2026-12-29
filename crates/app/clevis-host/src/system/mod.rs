mod autostart;
mod discovery;
mod repo_enable;
mod snapshot;

use discovery::{discover_plugins, resolve_cli_path};
pub(crate) use discovery::{
    find_single_library, is_host_managed_plugin_path, path_for_record, path_records,
    resolve_plugin_path,
};
pub(crate) use repo_enable::{load_enabled_overrides, record_enabled_override};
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
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

const SYSTEM_PLUGIN_REL: &str = "sys/nexusdb";
const BRIDGE_PLUGIN_ID: &str = "plugin-bridge";
const RESERVED_PERMISSION_IDS: &[&str] = &["host", "cli", "cli-control", "plugin-bridge"];

pub struct HostSystem {
    pub config: HostConfig,
    pub system_id: String,
    pub runtime: Arc<Runtime>,
    pub control: Arc<ControlPlaneClient>,
    pub state_store: Arc<PluginStateStore>,
    pub plugins: HashMap<String, PluginRecord>,
    pub manifests: HashMap<String, Manifest>,
    pub trust_store: TrustStore,
    pub pending_plugins: Vec<String>,
    pub scope_policies: HashMap<String, ScopePolicyInfo>,
    pub autostart_cycle_ran: AtomicBool,
}

#[derive(Debug)]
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
                let managed = clevis_platform::fs::is_managed_package_path(&old.library_path)
                    || clevis_platform::fs::is_managed_package_path(&old.manifest_path);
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
            let managed = clevis_platform::fs::is_managed_package_path(&old.library_path)
                || clevis_platform::fs::is_managed_package_path(&old.manifest_path);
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

        // Apply the repository enable list so a persisted enable/disable intent
        // written by the plugins-repo manager or control plane really controls
        // loading on the next start. System and reserved identities are never
        // overridden.
        let overrides = load_enabled_overrides(&config.plugin_dir);
        for (plugin_id, enabled) in overrides {
            if RESERVED_PERMISSION_IDS.contains(&plugin_id.as_str()) {
                continue;
            }
            let Some(record) = plugins.get_mut(&plugin_id) else {
                continue;
            };
            if record.trust_class == TRUST_SYSTEM {
                continue;
            }
            record.enabled = enabled;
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

        // 3b. Preload the system plugin-bridge (when installed) after nexusdb
        // and before ordinary plugins, so policy-routed loads can resolve a
        // remote execution target immediately.
        let mut preloaded: HashSet<String> = HashSet::from([system_id.clone()]);
        let mut bridge_loaded = false;
        if let Some(record) = plugins.get(BRIDGE_PLUGIN_ID).cloned() {
            let manifest = manifests
                .get(BRIDGE_PLUGIN_ID)
                .ok_or_else(|| format!("missing manifest for {BRIDGE_PLUGIN_ID}"))?
                .clone();
            let library = resolve_plugin_path(&config.plugin_dir, &record.library_path);
            let actual_hash = artifact_hash_hex(&library)
                .map_err(|e| format!("hash system plugin {BRIDGE_PLUGIN_ID}: {e}"))?;
            if record.artifact_hash.is_empty() || record.artifact_hash != actual_hash {
                return Err(format!(
                    "system plugin {BRIDGE_PLUGIN_ID} artifact hash mismatch; explicit re-admission required"
                ));
            }
            verify_library(&library, &manifest, &trust_store, config.trust_policy, true)
                .map_err(|e| format!("trust check system plugin {BRIDGE_PLUGIN_ID}: {e}"))?;
            let bridge_token = generate_bridge_token()?;
            let bridge_config = serde_json::json!({
                "socket": config.bridge_socket.to_string_lossy(),
                "token": bridge_token,
            })
            .to_string()
            .into_bytes();
            let spec = build_plugin_spec(&manifest, record.mount.as_deref(), None, 1, true);
            runtime
                .load_plugin(&library, spec, &bridge_config)
                .map_err(|e| format!("load system plugin {BRIDGE_PLUGIN_ID}: {e}"))?;
            runtime.set_bridge_client(
                clevis_bridge_protocol::BridgeClient::new(config.bridge_socket.clone())
                    .with_token(bridge_token),
            );
            preloaded.insert(BRIDGE_PLUGIN_ID.to_string());
            bridge_loaded = true;
        }

        // 4. Load enabled plugins in dependency order, cli-control first.
        let enabled: HashSet<String> = plugins
            .iter()
            .filter(|(plugin_id, record)| {
                plugin_id.as_str() != system_id
                    && !(bridge_loaded && plugin_id.as_str() == BRIDGE_PLUGIN_ID)
                    && record.enabled
                    && record.auto_load
            })
            .map(|(plugin_id, _)| plugin_id.clone())
            .collect();
        let resolution = dependency_order(&enabled, &plugins, &manifests, &preloaded)?;
        let load_order = resolution.order.clone();
        let pending: Vec<String> = resolution.pending.iter().cloned().collect();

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
            let host_system_source = is_host_managed_plugin_path(&config.plugin_dir, &library);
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
            let reason = resolution
                .plugins
                .get(plugin_id)
                .map(|deps| deps.reason.as_str())
                .unwrap_or("");
            eprintln!("plugin {plugin_id}: pending dependency ({reason}); not activated");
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
            system_id,
            runtime,
            control,
            state_store,
            plugins,
            manifests,
            trust_store,
            pending_plugins: pending,
            scope_policies,
            autostart_cycle_ran: AtomicBool::new(false),
        };
        system.recompute_inherited_permissions();
        system.sync_plugin_mounts();
        system.write_snapshot("startup")?;
        let pending_detail = system.pending_plugins.join(",");
        system.audit("host", "startup", "host", "ok", &pending_detail);
        Ok(system)
    }

    /// Best-effort cleanup on SIGTERM/SIGINT: signal worker groups to stop
    /// and flush NexusDB so HostContext state writes survive a host restart.
    pub fn shutdown_for_signal(&self) {
        for (service, method) in [
            ("/system/plugin-bridge/control", "shutdown"),
            ("/system/nexusdb/admin", "flush"),
        ] {
            let request = RpcRequest {
                version: clevis_rpc::RPC_VERSION,
                id: 0,
                service: service.to_string(),
                method: method.to_string(),
                payload: Vec::new(),
            };
            if let Err(error) = self.runtime.invoke("host", request) {
                eprintln!("shutdown cleanup {service}/{method} failed: {error}");
            }
        }
    }
}

mod startup;
mod sync;

use startup::{bootstrap_permissions, compute_paths, dependency_order, load_trust_store};
pub(crate) use startup::{build_plugin_spec, is_system_manifest};

fn generate_bridge_token() -> Result<String, String> {
    clevis_platform::random::token_hex(32)
        .map_err(|error| format!("generate bridge token: {error}"))
}
