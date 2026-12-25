use super::startup::*;
use super::*;

impl HostSystem {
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
            &self.system_id,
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
            &self.system_id,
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
        let host_system_source = is_host_managed_plugin_path(&self.config.plugin_dir, &library_abs);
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
