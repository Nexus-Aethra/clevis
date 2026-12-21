mod discovery;
mod snapshot;

use discovery::{discover_plugins, resolve_cli_path};
pub(crate) use discovery::{
    find_single_library, path_for_record, path_records, resolve_plugin_path,
};
use snapshot::{build_snapshot, now_ms};

use crate::adapter::{ControlPlaneClient, GrantRecord, PathRecord, PluginRecord, PluginStateStore};
use crate::config::HostConfig;
use clevis_core::{PermissionStore, PluginSpec, Runtime};
use clevis_manifest::Manifest;
use clevis_rpc::RpcRequest;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const SYSTEM_PLUGIN_REL: &str = "system/nexusdb";
const RESERVED_PERMISSION_IDS: &[&str] = &["host", "cli", "cli-control"];

pub struct HostSystem {
    pub config: HostConfig,
    pub runtime: Arc<Runtime>,
    pub control: Arc<ControlPlaneClient>,
    pub plugins: HashMap<String, PluginRecord>,
    pub manifests: HashMap<String, Manifest>,
}

struct DiscoveredPlugin {
    record: PluginRecord,
    manifest: Manifest,
}

impl HostSystem {
    pub fn start(config: HostConfig) -> Result<Self, String> {
        let bootstrap = bootstrap_permissions();
        let state_store = Arc::new(PluginStateStore::default());
        let control = Arc::new(ControlPlaneClient::default());
        let runtime = Arc::new(
            Runtime::with_policy(
                bootstrap.clone(),
                Duration::from_secs(10),
                Duration::from_secs(5),
            )
            .with_state_store(state_store.clone()),
        );
        state_store.bind(&runtime);
        control.bind(&runtime);

        // 1. Load the system nexusdb plugin first, before any DB-backed control data.
        let system_dir = config.plugin_dir.join(SYSTEM_PLUGIN_REL);
        let system_manifest_path = system_dir.join("plugin.clevis");
        let system_manifest = Manifest::load(&system_manifest_path)
            .map_err(|e| format!("load {}: {e}", system_manifest_path.display()))?;
        let system_id = system_manifest.plugin.id.clone();
        let system_library = find_single_library(&system_dir)?;
        let system_config = serde_json::json!({
            "data_dir": config.data_dir.to_string_lossy(),
            "shards": config.db_shards,
        })
        .to_string()
        .into_bytes();
        runtime
            .load_plugin(
                &system_library,
                PluginSpec {
                    id: system_id.clone(),
                    services: system_manifest.service_paths(),
                    reloadable: false,
                    persist_config: false,
                },
                &system_config,
            )
            .map_err(|e| format!("load system plugin {system_id}: {e}"))?;

        // 2. Discover plugin packages under plugin_dir and sync registry/paths to SQL.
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
        let mut path_owner: HashMap<String, String> = HashMap::new();
        let mut all_paths: Vec<PathRecord> = Vec::new();
        for item in &discovered {
            for path in path_records(
                &item.record.plugin_id,
                item.record.mount.as_deref(),
                &item.manifest,
            ) {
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

        let existing = control
            .load()
            .map_err(|e| format!("load control plane: {e}"))?;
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

        let mut plugins = HashMap::new();
        let mut manifests = HashMap::new();
        for item in discovered {
            let mut record = item.record;
            if let Some(old) = existing_plugins.get(&record.plugin_id) {
                record.enabled = old.enabled;
                record.auto_load = old.auto_load;
                // Mount can be overridden by declarative apply; discovery must not clobber it.
                record.mount = old.mount.clone();
            }
            let changed = existing_plugins
                .get(&record.plugin_id)
                .map(|old| old != &record)
                .unwrap_or(true);
            if changed {
                control
                    .put_plugin(&record)
                    .map_err(|e| format!("persist plugin {}: {e}", record.plugin_id))?;
            }
            plugins.insert(record.plugin_id.clone(), record);
            manifests.insert(item.manifest.plugin.id.clone(), item.manifest);
        }
        for old in existing_plugins.values() {
            if !plugins.contains_key(&old.plugin_id) {
                control
                    .delete_plugin(&old.plugin_id)
                    .map_err(|e| format!("delete stale plugin {}: {e}", old.plugin_id))?;
            }
        }
        all_paths.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.plugin_id.cmp(&right.plugin_id))
        });
        if existing_paths != all_paths {
            control
                .replace_all_paths(&all_paths)
                .map_err(|e| format!("persist paths: {e}"))?;
        }

        // 3. Apply DB grants on top of in-memory bootstrap grants.
        let mut effective = bootstrap.clone();
        for grant in &existing.grants {
            if RESERVED_PERMISSION_IDS.contains(&grant.plugin_id.as_str()) {
                continue;
            }
            for service in &grant.services {
                effective.grant(grant.plugin_id.clone(), service.clone());
            }
        }
        runtime.replace_permissions(effective);

        // 4. Load enabled plugins in deterministic order, cli-control first.
        let manifest_map: HashMap<String, String> = plugins
            .iter()
            .map(|(plugin_id, record)| {
                let path = resolve_plugin_path(&config.plugin_dir, &record.manifest_path);
                (plugin_id.clone(), path.to_string_lossy().into_owned())
            })
            .collect();
        let cli_control_config = serde_json::json!({ "manifests": manifest_map })
            .to_string()
            .into_bytes();

        let mut load_order: Vec<String> = plugins
            .keys()
            .filter(|plugin_id| plugin_id.as_str() != system_id)
            .cloned()
            .collect();
        load_order.sort_by(|left, right| {
            let rank = |id: &str| if id == "cli-control" { 0 } else { 1 };
            rank(left).cmp(&rank(right)).then_with(|| left.cmp(right))
        });
        for plugin_id in load_order {
            let record = plugins
                .get(&plugin_id)
                .cloned()
                .ok_or_else(|| format!("missing plugin record {plugin_id}"))?;
            if !record.enabled || !record.auto_load {
                continue;
            }
            let manifest = manifests
                .get(&plugin_id)
                .cloned()
                .ok_or_else(|| format!("missing manifest for {plugin_id}"))?;
            let library = resolve_plugin_path(&config.plugin_dir, &record.library_path);
            let config_bytes = if plugin_id == "cli-control" {
                cli_control_config.clone()
            } else {
                Vec::new()
            };
            runtime
                .load_plugin(
                    &library,
                    PluginSpec {
                        id: plugin_id.clone(),
                        services: manifest.service_paths(),
                        reloadable: true,
                        persist_config: plugin_id != "cli-control",
                    },
                    &config_bytes,
                )
                .map_err(|e| format!("load plugin {plugin_id}: {e}"))?;
        }

        let system = Self {
            config,
            runtime,
            control,
            plugins,
            manifests,
        };
        system.sync_plugin_mounts();
        system.write_snapshot("startup")?;
        Ok(system)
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
                let mut services: Vec<String> = services
                    .iter()
                    .filter(|service| !service.starts_with("/system/"))
                    .cloned()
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

    pub fn write_snapshot(&self, reason: &str) -> Result<u64, String> {
        let snapshot = build_snapshot(&self.runtime, &self.plugins, &self.manifests)?;
        let payload = serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?;
        self.control
            .append_snapshot(now_ms(), reason, &payload)
            .map_err(|e| format!("append snapshot: {e}"))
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
        let mut record = self
            .plugins
            .get(plugin_id)
            .cloned()
            .unwrap_or(PluginRecord {
                plugin_id: plugin_id.to_string(),
                version: manifest.plugin.version.clone(),
                mount: manifest.plugin.mount.clone(),
                manifest_path: path_for_record(&self.config.plugin_dir, &manifest_abs),
                library_path: path_for_record(&self.config.plugin_dir, &library_abs),
                enabled: true,
                auto_load: true,
            });
        record.version = manifest.plugin.version.clone();
        record.manifest_path = path_for_record(&self.config.plugin_dir, &manifest_abs);
        record.library_path = path_for_record(&self.config.plugin_dir, &library_abs);
        let paths = path_records(plugin_id, record.mount.as_deref(), &manifest);
        self.control
            .put_plugin(&record)
            .map_err(|e| format!("persist plugin {plugin_id}: {e}"))?;
        self.control
            .replace_paths(plugin_id, &paths)
            .map_err(|e| format!("persist paths for {plugin_id}: {e}"))?;
        self.plugins.insert(plugin_id.to_string(), record);
        self.manifests.insert(plugin_id.to_string(), manifest);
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
        self.manifests
            .get(plugin_id)
            .and_then(|manifest| manifest.provides.first())
            .map(|provide| provide.path.clone())
    }

    pub fn manifest_path_for(&self, plugin_id: &str) -> Option<PathBuf> {
        self.plugins
            .get(plugin_id)
            .map(|record| resolve_plugin_path(&self.config.plugin_dir, &record.manifest_path))
    }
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
