//! v-kernel instance scope for [`super::InstanceController`].
//!
//! Owns runtime assembly, the hot reconcile path (load/reload/unload through
//! the shared `Runtime` primitives) and the full stop/rebuild fallback with
//! record persistence, audit and rollback.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clevis_bridge_protocol::{BridgeClient, BRIDGE_PLUGIN_ID};
use clevis_kernel_api::VKernelId;
use clevis_manifest::{normalize_path, Layer, Manifest};
use clevis_repo::{Repo, RepoError};
use clevis_rpc::{interface_catalog, PermissionStore, ReloadRequest};

use super::super::kernel::catalog::CatalogEntry;
use super::super::kernel::meta::{VKernelPin, VKernelRecord, VKernelRollback};
use super::super::kernel::{normalize_plugins, VKernelLiveState};
use super::super::runtime::Runtime;
use super::super::vkernel::runtime::{VKernelRuntime, VKernelVirtualPlugin};
use super::super::vkernel::state::KernelMappedStateStore;
use super::super::vkernel::virtual_plugins::{
    build_virtual_artifact_spec, instantiate_virtual_handler, plan_virtual_plugins,
    virtual_asset_meta_from_entry, VirtualPluginPlan, BACKING_ARTIFACT, ORIGIN_BOOTSTRAP,
    ORIGIN_VIRTUAL,
};
use super::super::{CoreError, StateStore};
use super::{
    build_plugin_spec, lock_error, order_plugins, validate_requirements, InstanceController,
};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn cleanup_loaded(runtime: &Arc<Runtime>, loaded: &[String]) {
    for plugin_id in loaded.iter().rev() {
        let _ = runtime.unload_plugin(plugin_id, false);
    }
}

fn generate_bridge_token() -> Result<String, String> {
    clevis_platform::random::token_hex(32)
        .map_err(|error| format!("generate bridge token: {error}"))
}

struct VKernelBridgeBootstrap {
    entry: CatalogEntry,
}

/// Static selection plan for one v-kernel record: resolved pinned entries,
/// auto-assembled virtual plugin plan and deterministic load order. Building
/// the plan performs selection + validation without loading any plugin code.
pub(crate) struct VKernelRuntimePlan {
    pub entries: BTreeMap<String, CatalogEntry>,
    pub virtual_plan: VirtualPluginPlan,
    pub order: Vec<String>,
}

impl VKernelRuntimePlan {
    fn combined_entries(
        &self,
        core: &super::super::kernel::KernelCore,
    ) -> BTreeMap<String, CatalogEntry> {
        let mut entries = self.entries.clone();
        for artifact in &self.virtual_plan.artifacts {
            entries
                .entry(artifact.plugin_id.clone())
                .or_insert_with(|| artifact.entry.clone());
        }
        if let Some(entry) = core.catalog_entry(BRIDGE_PLUGIN_ID) {
            entries.entry(BRIDGE_PLUGIN_ID.to_string()).or_insert(entry);
        }
        entries
    }
}

impl<'a> InstanceController<'a> {
    /// Resolve the newest installable artifact for `plugin_id`. An initialized
    /// global repository is authoritative; direct catalog/plugin-dir entries
    /// are only a fallback for profiles whose repository is not initialized.
    pub(crate) fn resolve_install_entry(
        &self,
        plugin_id: &str,
    ) -> Result<(CatalogEntry, Option<u64>), CoreError> {
        let core = self.core();
        match Repo::open_data_dir(&core.profile.data_dir) {
            Ok(repo) => {
                let head = repo.head().map_err(|error| {
                    CoreError::kernel("KERNEL_REPO_CORRUPT", format!("read repo head: {error}"))
                })?;
                let catalog = repo.list_entries(Some(head.revision)).map_err(|error| {
                    CoreError::kernel("KERNEL_REPO_CORRUPT", format!("list repo entries: {error}"))
                })?;
                if let Some(entry) = catalog
                    .entries
                    .into_iter()
                    .find(|entry| entry.plugin_id == plugin_id)
                {
                    let verified = repo.verify_package(&entry).map_err(|error| {
                        CoreError::kernel(
                            "KERNEL_REPO_CORRUPT",
                            format!("verify package for {plugin_id}: {error}"),
                        )
                    })?;
                    let manifest = Manifest::load(&verified.manifest_path).map_err(|error| {
                        CoreError::kernel(
                            "MANIFEST_INVALID",
                            format!("load manifest for {plugin_id}: {error}"),
                        )
                    })?;
                    if manifest.plugin.id != plugin_id
                        || manifest.plugin.layer != entry.layer
                        || format!("{:016x}", manifest.interface_hash()) != entry.interface_hash
                        || manifest.plugin.state_schema != entry.state_schema
                    {
                        return Err(CoreError::kernel(
                            "PIN_MISMATCH",
                            format!(
                                "package manifest for {plugin_id} disagrees with repository entry"
                            ),
                        ));
                    }
                    let artifact_sha256 = entry.artifact_sha256.clone();
                    return Ok((
                        CatalogEntry {
                            plugin_id: plugin_id.to_string(),
                            layer: manifest.plugin.layer,
                            trust_class: entry.trust_class.as_str().to_string(),
                            manifest_sha256: entry.manifest_sha256,
                            artifact_sha256: Some(artifact_sha256),
                            library_path: Some(verified.artifact_path),
                            manifest,
                        },
                        Some(head.revision),
                    ));
                }
                // An initialized repository is authoritative: never silently
                // fall back to legacy plugin-dir/catalog entries for a plugin
                // that is absent from the repository head.
                return Err(CoreError::kernel(
                    "PLUGIN_NOT_FOUND",
                    format!(
                        "plugin {plugin_id} is not present in the kernel repository at revision {}",
                        head.revision
                    ),
                ));
            }
            Err(RepoError::NotInitialized { .. }) => {}
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        }
        if let Some(entry) = core.catalog_entry(plugin_id) {
            return Ok((entry, None));
        }
        Err(CoreError::kernel(
            "PLUGIN_NOT_FOUND",
            format!("plugin {plugin_id} is not present in the kernel catalog or repository"),
        ))
    }

    /// Selection + static validation stage for one v-kernel record: resolves
    /// every pinned plugin, checks layer/pin/requirements, plans virtual
    /// plugins and computes load order. No plugin code is loaded.
    pub(crate) fn prepare_vkernel_plan(
        &self,
        record: &VKernelRecord,
    ) -> Result<VKernelRuntimePlan, CoreError> {
        let core = self.core();
        let meta = core.meta.lock().map_err(lock_error)?.clone();
        let available_services = core.available_kernel_service_versions();
        let mut entries: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        for plugin_id in &record.plugins {
            let expected = record.pins.get(plugin_id).ok_or_else(|| {
                CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("plugin {plugin_id} has no pinned artifact in v-kernel metadata"),
                )
            })?;
            let entry = core.resolve_pinned_entry(plugin_id, expected)?;
            if entry.layer != Layer::VKernel {
                return Err(CoreError::kernel(
                    "LAYER_MISMATCH",
                    format!(
                        "plugin {plugin_id} declares layer {} and cannot run as a v-kernel plugin",
                        entry.layer
                    ),
                ));
            }
            let pin = entry.pin()?;
            if &pin != expected {
                return Err(CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("plugin {plugin_id} artifact does not match its v-kernel pin"),
                ));
            }
            validate_requirements(
                &entry,
                &record.kernel_services,
                &meta.kernel_services,
                &available_services,
            )?;
            entries.insert(plugin_id.clone(), entry);
        }
        let virtual_plan = plan_virtual_plugins(core, record)?;
        let order = order_plugins(&entries, &record.plugins);
        Ok(VKernelRuntimePlan {
            entries,
            virtual_plan,
            order,
        })
    }

    /// Static preflight for a stopped instance: selection checks, trust/hash
    /// verification and descriptor/ABI inspection without instantiating any
    /// plugin (so an embedded UI renderer is never loaded in a throwaway
    /// runtime just to validate a record).
    pub(crate) fn validate_vkernel_record_static(
        &self,
        record: &VKernelRecord,
    ) -> Result<(), CoreError> {
        let vk_id = record.vk_id()?;
        let plan = self.prepare_vkernel_plan(record)?;
        let mut checked: HashSet<String> = HashSet::new();
        for (plugin_id, entry) in &plan.entries {
            self.enforce_scope_trust(&vk_id, entry)?;
            let library = self.verify_entry_library(entry, plugin_id)?;
            let spec = build_plugin_spec(entry, entry.trust_class == "system");
            crate::inspect_library(&library, Some(&spec))?;
            checked.insert(plugin_id.clone());
        }
        for artifact in &plan.virtual_plan.artifacts {
            if !checked.insert(artifact.plugin_id.clone()) {
                continue;
            }
            self.enforce_scope_trust(&vk_id, &artifact.entry)?;
            let library = self.verify_entry_library(&artifact.entry, &artifact.plugin_id)?;
            let spec = build_virtual_artifact_spec(&artifact.entry);
            crate::inspect_library(&library, Some(&spec))?;
        }
        if let Some(bridge_entry) = self.core().catalog_entry(BRIDGE_PLUGIN_ID) {
            if checked.insert(BRIDGE_PLUGIN_ID.to_string()) {
                let library = self.verify_entry_library(&bridge_entry, BRIDGE_PLUGIN_ID)?;
                let spec = build_plugin_spec(&bridge_entry, bridge_entry.trust_class == "system");
                crate::inspect_library(&library, Some(&spec))?;
            }
        }
        Ok(())
    }

    /// Full runtime assembly for one v-kernel record. Used by start and by
    /// the rebuild fallback after an unsupported hot change.
    pub(crate) fn build_vkernel_runtime(
        &self,
        record: &VKernelRecord,
    ) -> Result<VKernelRuntime, CoreError> {
        let core = self.core();
        let vk_id = record.vk_id()?;
        let VKernelRuntimePlan {
            mut entries,
            virtual_plan,
            order,
        } = self.prepare_vkernel_plan(record)?;
        let state_store: Arc<dyn StateStore> =
            Arc::new(KernelMappedStateStore::new(core.clone(), vk_id.clone()));
        let runtime = Arc::new(
            self.runtime_shell()
                .with_state_store(state_store)
                .with_kernel(core.clone(), vk_id.clone()),
        );
        // Virtual system plugins may call interfaces supplied by another
        // virtual plugin of the same v-kernel (for example storage importing
        // /system/nexusdb/record). Ordinary plugins and store demos still need
        // an explicit grant recorded by the kernel admin.
        runtime.replace_inherited_permissions(virtual_plan.inherited_permissions());
        let mut loaded = Vec::new();
        let mut loaded_ids: HashSet<String> = HashSet::new();
        let mut virtual_plugins: Vec<VKernelVirtualPlugin> = Vec::new();
        // Worker-host coexistence: when the system `plugin-bridge` artifact is
        // present in the catalog, give this v-kernel a private bridge socket
        // and token, load the plugin before any selected plugin and
        // install its BridgeClient. Policy and worker groups therefore stay
        // isolated per v-kernel; without the artifact the runtime is unchanged.
        let bridge = self.bootstrap_vkernel_bridge(&runtime, &vk_id, &entries)?;
        let bridge_loaded = bridge.is_some();
        if bridge_loaded {
            // Scope-attribute trigger: push persisted node attributes into
            // the bridge execution policy before any plugin loads, so a
            // scope attributed with `worker-group:*` routes its providers
            // into a worker process on first load.
            self.sync_scope_policies(&vk_id, &runtime)?;
        }
        if let Some(bridge) = &bridge {
            entries.insert(BRIDGE_PLUGIN_ID.to_string(), bridge.entry.clone());
            loaded.push(BRIDGE_PLUGIN_ID.to_string());
            loaded_ids.insert(BRIDGE_PLUGIN_ID.to_string());
            let meta = virtual_plan
                .meta_for(BRIDGE_PLUGIN_ID)
                .cloned()
                .unwrap_or_else(|| {
                    virtual_asset_meta_from_entry(&bridge.entry, ORIGIN_BOOTSTRAP, BACKING_ARTIFACT)
                });
            virtual_plugins.push(meta.into());
        }
        // Existing v-kernel grants (for example a plugin's own
        // `/common/storage` import) must be visible before plugins load so an
        // automatic `initial` restore hook can call its dependencies during
        // startup. The final block below still adds the standard `cli`/`host`
        // grants for every loaded service.
        let existing_grants = core
            .grants
            .lock()
            .map_err(lock_error)?
            .get(vk_id.as_str())
            .cloned()
            .unwrap_or_default();
        runtime.replace_permissions(existing_grants);
        // Handler-backed virtual plugins (nexusdb, plugins-repo) execute in
        // process through the same routing/permission layer as artifacts and
        // load first so artifact plugins that import a kernel-provided
        // interface (for example storage -> /system/nexusdb/record) can see
        // the provider during their startup path.
        for handler in &virtual_plan.handlers {
            if loaded_ids.contains(&handler.plugin_id) {
                continue;
            }
            let implementation =
                instantiate_virtual_handler(handler.kind, core.clone(), vk_id.clone());
            if let Err(error) = runtime.load_virtual_plugin(handler.spec.clone(), implementation) {
                cleanup_loaded(&runtime, &loaded);
                return Err(error);
            }
            loaded.push(handler.plugin_id.clone());
            loaded_ids.insert(handler.plugin_id.clone());
            virtual_plugins.push(handler.meta.clone().into());
        }
        // Auto-assembled artifact plugins (storage/registry/clevis-gateway)
        // come from the catalog (or from an explicit pin when the record also
        // selects the same id historically) and load through the normal
        // verified-library path into this v-kernel's private runtime.
        for artifact in &virtual_plan.artifacts {
            let plugin_id = artifact.plugin_id.clone();
            if loaded_ids.contains(&plugin_id) {
                continue;
            }
            let entry = entries
                .get(&plugin_id)
                .cloned()
                .unwrap_or_else(|| artifact.entry.clone());
            let spec = build_virtual_artifact_spec(&entry);
            if let Err(error) = self.enforce_scope_trust(&vk_id, &entry) {
                cleanup_loaded(&runtime, &loaded);
                return Err(error);
            }
            if let Err(error) =
                self.load_entry_into_runtime(&runtime, &entry, spec, &[], &plugin_id)
            {
                cleanup_loaded(&runtime, &loaded);
                return Err(error);
            }
            entries.insert(plugin_id.clone(), entry.clone());
            loaded.push(plugin_id.clone());
            loaded_ids.insert(plugin_id.clone());
            let meta = virtual_asset_meta_from_entry(&entry, ORIGIN_VIRTUAL, BACKING_ARTIFACT);
            virtual_plugins.push(meta.into());
        }
        for plugin_id in order {
            // bootstrap_vkernel_bridge already loaded plugin-bridge exactly
            // once. An explicit `--plugins ...,plugin-bridge` selection must
            // not load it a second time (already-loaded error / duplicate
            // mounts and grants); it stays in `entries`/`loaded` from bootstrap.
            if bridge_loaded && plugin_id == BRIDGE_PLUGIN_ID {
                continue;
            }
            if loaded_ids.contains(&plugin_id) {
                continue;
            }
            let entry = entries.get(&plugin_id).expect("ordered plugin exists");
            if let Err(error) = self.enforce_scope_trust(&vk_id, entry) {
                cleanup_loaded(&runtime, &loaded);
                return Err(error);
            }
            let system = entry.trust_class == "system";
            let spec = build_plugin_spec(entry, system);
            if let Err(error) = self.load_entry_into_runtime(&runtime, entry, spec, &[], &plugin_id)
            {
                cleanup_loaded(&runtime, &loaded);
                return Err(error);
            }
            loaded.push(plugin_id.clone());
            loaded_ids.insert(plugin_id);
        }
        let mut mounts = HashMap::new();
        for plugin_id in &loaded {
            if let Some(entry) = entries.get(plugin_id) {
                if let Some(mount) = &entry.manifest.plugin.mount {
                    if let Some(normalized) = normalize_path(mount) {
                        mounts.insert(plugin_id.clone(), normalized);
                    }
                }
            } else if let Some(handler) = virtual_plan
                .handlers
                .iter()
                .find(|item| &item.plugin_id == plugin_id)
            {
                if let Some(normalized) = normalize_path(&handler.display_mount) {
                    mounts.insert(plugin_id.clone(), normalized);
                }
            }
        }
        runtime.replace_plugin_mounts(mounts.clone());
        let mut permissions = core
            .grants
            .lock()
            .map_err(lock_error)?
            .get(vk_id.as_str())
            .cloned()
            .unwrap_or_default();
        for plugin_id in &loaded {
            if let Some(entry) = entries.get(plugin_id) {
                for service in entry.manifest.effective_services(None) {
                    for role in ["cli", "host"] {
                        permissions.grant(role, service.effective_path.clone());
                        permissions.grant(role, service.logical_path.clone());
                    }
                }
                self.apply_scope_default_grants(&vk_id, entry, &mut permissions)?;
            } else if let Some(handler) = virtual_plan
                .handlers
                .iter()
                .find(|item| &item.plugin_id == plugin_id)
            {
                for service in &handler.spec.services {
                    for role in ["cli", "host"] {
                        permissions.grant(role, service.clone());
                    }
                }
            }
        }
        runtime.replace_permissions(permissions);
        Ok(VKernelRuntime {
            runtime,
            vk_id,
            started_at_ms: now_ms(),
            plugins: loaded,
            mounts,
            virtual_plugins,
        })
    }

    /// Loads the system `plugin-bridge` plugin into a freshly built v-kernel
    /// runtime and installs a private [`BridgeClient`].
    ///
    /// Each v-kernel gets its own Unix socket under the opaque runtime `run/`
    /// directory and its own random host token, so bridge
    /// policy and plugin-owned worker processes never cross
    /// v-kernel boundaries. Returns `None` when no `plugin-bridge` artifact is
    /// cataloged (the common kernel-host/unit-test setup).
    fn bootstrap_vkernel_bridge(
        &self,
        runtime: &Arc<Runtime>,
        vk_id: &VKernelId,
        entries: &BTreeMap<String, CatalogEntry>,
    ) -> Result<Option<VKernelBridgeBootstrap>, CoreError> {
        let core = self.core();
        // Reuse the artifact already resolved for an explicit
        // `--plugins ...,plugin-bridge` selection (layer/pin validated),
        // otherwise auto-preload the catalog entry for the implicit path.
        let entry = match entries.get(BRIDGE_PLUGIN_ID) {
            Some(entry) => entry.clone(),
            None => match core.catalog_entry(BRIDGE_PLUGIN_ID) {
                Some(entry) => entry,
                None => return Ok(None),
            },
        };
        let system = entry.trust_class == "system";
        let library = entry.library_path()?.to_path_buf();
        let spec = build_plugin_spec(&entry, system);
        clevis_trust::verify_library(
            &library,
            &entry.manifest,
            &core.trust_store,
            core.trust_policy,
            system,
        )
        .map_err(|error| {
            CoreError::kernel(
                "TRUST_DENIED",
                format!("trust check {BRIDGE_PLUGIN_ID} for v-kernel {vk_id}: {error}"),
            )
        })?;
        let run_dir = core.profile.data_dir.join("run");
        let socket_path = run_dir.join(format!("bridge-{}.sock", vk_id.as_str()));
        // `struct sockaddr_un.sun_path` is 108 bytes including the trailing
        // NUL, so the path itself may be at most 107 bytes. Fail with a clear
        // BRIDGE_INIT error before creating the directory/binding instead of
        // surfacing an opaque bind(2) failure on long data dirs or v-kernel ids.
        // `as_encoded_bytes` is the cross-platform OS-string byte view (WTF-8
        // on Windows); the limit only applies to the Unix socket path below.
        let socket_path_len = socket_path.as_os_str().as_encoded_bytes().len();
        if socket_path_len >= 108 {
            return Err(CoreError::kernel(
                "BRIDGE_INIT",
                format!(
                    "bridge socket path {} is {socket_path_len} bytes; Unix sun_path allows at most 107 bytes before the NUL terminator (shorten --data-dir or the v-kernel id)",
                    socket_path.display()
                ),
            ));
        }
        fs::create_dir_all(&run_dir).map_err(|error| {
            CoreError::kernel(
                "BRIDGE_INIT",
                format!("create bridge run dir {}: {error}", run_dir.display()),
            )
        })?;
        let token = generate_bridge_token().map_err(|error| {
            CoreError::kernel("BRIDGE_INIT", format!("generate bridge token: {error}"))
        })?;
        let config = serde_json::json!({
            "socket": socket_path.to_string_lossy().as_ref(),
            "token": token,
        });
        runtime.load_plugin(&library, spec, config.to_string().as_bytes())?;
        runtime.set_bridge_client(BridgeClient::new(socket_path.clone()).with_token(token));
        Ok(Some(VKernelBridgeBootstrap { entry }))
    }

    /// Scope-attribute trigger: translate persisted scope policies of this
    /// v-kernel into the bridge execution policy and apply it to the running
    /// bridge. Returns the worker-group overrides keyed by plugin id so the
    /// hot reconcile path can decide where each plugin must run without a
    /// full rebuild.
    ///
    /// Any scope without an `execution` attribute contributes the implicit
    /// `local` target; the bridge keeps rejecting non-local defaults, so
    /// only explicitly attributed paths leave the host process.
    pub(crate) fn sync_scope_policies(
        &self,
        vk_id: &VKernelId,
        runtime: &Arc<Runtime>,
    ) -> Result<std::collections::BTreeSet<String>, CoreError> {
        let mut reload = std::collections::BTreeSet::new();
        let Some(client) = runtime.bridge_client() else {
            return Ok(reload);
        };
        let policies = self.core().control.load_scopes_for(vk_id.as_str())?;
        let mut policy = clevis_bridge_protocol::ExecutionPolicy::default();
        for item in policies {
            let Some(execution) = item.execution.as_deref() else {
                continue;
            };
            let rule = if execution == "local" {
                clevis_bridge_protocol::ExecutionTarget::Local
            } else if let Some(group) = execution.strip_prefix("worker-group:") {
                clevis_bridge_protocol::ExecutionTarget::Group(group.to_string())
            } else {
                continue;
            };
            policy = policy.with_rule(&item.scope, rule).map_err(|message| {
                CoreError::kernel(
                    "DATA_VALIDATION",
                    format!("scope {}: {message}", item.scope),
                )
            })?;
        }
        // Compare the effective rule map with the bridge's current policy:
        // unchanged policies must not bump the epoch, while added, removed
        // or retargeted rules (including demotions back to local) all mark
        // their path as changed so providers get reloaded.
        let current = client.get_policy().map_err(|error| {
            CoreError::kernel(
                "BRIDGE_POLICY",
                format!("read bridge execution policy: {error}"),
            )
        })?;
        let mut changed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (path, target) in &policy.path_rules {
            if current.path_rules.get(path) != Some(target) {
                changed.insert(path.clone());
            }
        }
        for path in current.path_rules.keys() {
            if !policy.path_rules.contains_key(path) {
                changed.insert(path.clone());
            }
        }
        if current.path_rules != policy.path_rules {
            client.set_policy(policy).map_err(|error| {
                CoreError::kernel(
                    "BRIDGE_POLICY",
                    format!("apply scope execution policy: {error}"),
                )
            })?;
        }
        if !changed.is_empty() {
            let core = self.core();
            let catalog = core
                .catalog
                .read()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel catalog lock poisoned"))?;
            for entry in catalog.entries.values() {
                if entry.layer != Layer::VKernel {
                    continue;
                }
                let provides = entry
                    .manifest
                    .effective_services(None)
                    .iter()
                    .any(|service| {
                        changed.iter().any(|path| {
                            service.effective_path == *path
                                || clevis_manifest::is_path_within(path, &service.effective_path)
                        })
                    });
                if provides {
                    reload.insert(entry.plugin_id.clone());
                }
            }
        }
        Ok(reload)
    }

    /// Recomputes and installs the runtime permission store for a running
    /// instance from the persisted record (persistent grants, cli/host
    /// grants and scope default_grants). The scope-attribute trigger calls
    /// this so default_grants changes and revocations on a running instance
    /// take effect without a restart.
    pub(crate) fn reconcile_runtime_permissions(
        &self,
        vk_id: &VKernelId,
        runtime_view: &Arc<VKernelRuntime>,
    ) -> Result<(), CoreError> {
        let record = self.core().vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let plan = self.prepare_vkernel_plan(&record)?;
        let permissions = self.compute_permissions(vk_id, &plan, &runtime_view.plugins)?;
        runtime_view.runtime.replace_permissions(permissions);
        Ok(())
    }
    /// Scope policies whose path prefix covers one of the entry's effective
    /// services (matching the same prefix rule the bridge uses for execution
    /// targets).
    pub(crate) fn scope_policies_for(
        &self,
        vk_id: &VKernelId,
        entry: &CatalogEntry,
    ) -> Result<Vec<super::super::kernel::scope::ScopePolicy>, CoreError> {
        let policies = self.core().control.load_scopes_for(vk_id.as_str())?;
        if policies.is_empty() {
            return Ok(policies);
        }
        let services: Vec<String> = entry
            .manifest
            .effective_services(None)
            .into_iter()
            .map(|service| service.effective_path)
            .collect();
        Ok(policies
            .into_iter()
            .filter(|policy| {
                services
                    .iter()
                    .any(|service| clevis_manifest::is_path_within(&policy.scope, service))
            })
            .collect())
    }

    /// Enforces the `required_trust` node attribute: a scope that requires
    /// system trust rejects ordinary entries. Other trust levels are accepted
    /// because every cataloged entry already passed the trust store check.
    pub(crate) fn enforce_scope_trust(
        &self,
        vk_id: &VKernelId,
        entry: &CatalogEntry,
    ) -> Result<(), CoreError> {
        for policy in self.scope_policies_for(vk_id, entry)? {
            let Some(required) = policy.required_trust.as_deref() else {
                continue;
            };
            let allowed = match required {
                "system" => entry.trust_class == "system",
                "trusted" | "untrusted" => true,
                _ => false,
            };
            if !allowed {
                return Err(CoreError::kernel(
                    "SCOPE_TRUST_DENIED",
                    format!(
                        "plugin {} is covered by scope {} requiring trust {} but its trust class is {}",
                        entry.plugin_id, policy.scope, required, entry.trust_class
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Applies the `default_grants` node attribute: every scope covering the
    /// entry's services grants those paths to the plugin acting as caller.
    pub(crate) fn apply_scope_default_grants(
        &self,
        vk_id: &VKernelId,
        entry: &CatalogEntry,
        permissions: &mut PermissionStore,
    ) -> Result<(), CoreError> {
        for policy in self.scope_policies_for(vk_id, entry)? {
            for grant in &policy.default_grants {
                if let Some(canonical) = clevis_rpc::canonical_grant_path(grant) {
                    permissions.grant(entry.plugin_id.clone(), canonical);
                }
            }
        }
        Ok(())
    }
    pub(crate) fn start_vkernel_locked(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let kernel = self.kernel;
        let core = self.core();
        let record = core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if !record.enabled {
            return Err(CoreError::kernel(
                "VKERNEL_DISABLED",
                format!("v-kernel {vk_id} is disabled"),
            ));
        }
        if kernel.runtime_for(vk_id).is_some() {
            return Ok(());
        }
        let built = self.build_vkernel_runtime(&record);
        match built {
            Ok(runtime) => {
                kernel
                    .runtimes
                    .lock()
                    .map_err(lock_error)?
                    .insert(vk_id.as_str().to_string(), Arc::new(runtime));
                kernel.set_live_state(vk_id.as_str(), VKernelLiveState::Running);
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    "vkernel.start",
                    vk_id.as_str(),
                    Some(&record.store_binding.store_uid),
                    None,
                    "ok",
                    "",
                );
                Ok(())
            }
            Err(error) => {
                kernel.set_live_state(vk_id.as_str(), VKernelLiveState::Failed(error.to_string()));
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    "vkernel.start",
                    vk_id.as_str(),
                    Some(&record.store_binding.store_uid),
                    None,
                    error.kernel_code().unwrap_or("error"),
                    &error.to_string(),
                );
                Err(error)
            }
        }
    }

    pub(crate) fn stop_vkernel_locked(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let kernel = self.kernel;
        let core = self.core();
        let record = core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let runtime = kernel
            .runtimes
            .lock()
            .map_err(lock_error)?
            .remove(vk_id.as_str());
        let Some(runtime) = runtime else {
            kernel.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
            return Ok(());
        };
        // Tear down this v-kernel's private worker groups before unloading the
        // bridge plugin: the control shutdown stops plugin-owned worker child
        // processes and removes the per-v-kernel socket. Best-effort; unload
        // still proceeds.
        if let Some(client) = runtime.runtime.bridge_client() {
            let socket_path = client.socket_path().to_path_buf();
            let _ = client.shutdown();
            let _ = fs::remove_file(&socket_path);
        }
        let shutdown = runtime.runtime.shutdown();
        drop(runtime);
        match shutdown {
            Ok(()) => {
                kernel.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    "vkernel.stop",
                    vk_id.as_str(),
                    Some(&record.store_binding.store_uid),
                    None,
                    "ok",
                    "",
                );
                Ok(())
            }
            Err(error) => {
                kernel.set_live_state(vk_id.as_str(), VKernelLiveState::Failed(error.to_string()));
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    "vkernel.stop",
                    vk_id.as_str(),
                    Some(&record.store_binding.store_uid),
                    None,
                    "error",
                    &error.to_string(),
                );
                Err(error)
            }
        }
    }

    /// Unified record-change pipeline for a v-kernel:
    /// - running: hot reconcile via Runtime load/reload/unload when the change
    ///   is an incremental plugin-set change; otherwise stop -> persist ->
    ///   rebuild with rollback (the historical path).
    /// - stopped: static selection/trust/ABI validation, then persist + audit.
    pub(crate) fn apply_vkernel_record_change(
        &self,
        vk_id: &VKernelId,
        old_record: VKernelRecord,
        updated_record: VKernelRecord,
        operation: &str,
        plugin_id: &str,
        validate_stopped: bool,
    ) -> Result<(), CoreError> {
        let kernel = self.kernel;
        let core = self.core();
        let was_running = kernel.runtime_for(vk_id).is_some();
        if was_running {
            if self.try_hot_reconcile(vk_id, &old_record, &updated_record, operation, plugin_id)? {
                return Ok(());
            }
            kernel.stop_vkernel_locked(vk_id)?;
        } else if validate_stopped {
            // Stopped instances have no runtime to restart, so validate the
            // whole updated selection (including previously installed plugins)
            // before persisting it. A pre-existing bad plugin must be removed
            // before unrelated installs can pass this fail-closed preflight.
            self.validate_vkernel_record_static(&updated_record)?;
        }
        if let Err(error) = core.control.save_vkernel(&updated_record) {
            if was_running {
                if let Err(restart) = kernel.start_vkernel_locked(vk_id) {
                    let detail = format!(
                        "{operation} failed to write record: {error}; restart previous runtime failed: {restart}"
                    );
                    let _ = core.audit_event(
                        vk_id.as_str(),
                        "kernel",
                        operation,
                        plugin_id,
                        None,
                        None,
                        "rollback_failed",
                        &detail,
                    );
                    return Err(CoreError::kernel("ROLLBACK_FAILED", detail));
                }
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    "error",
                    &format!(
                        "{operation} failed to write record: {error}; previous runtime restarted"
                    ),
                );
            } else {
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    "error",
                    &format!("{operation} failed to write record: {error}"),
                );
            }
            return Err(error);
        }
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        if was_running {
            if let Err(error) = kernel.start_vkernel_locked(vk_id) {
                let mut problems = Vec::new();
                match core.control.save_vkernel(&old_record) {
                    Ok(()) => {
                        match core.vkernels.lock() {
                            Ok(mut records) => {
                                records.insert(vk_id.as_str().to_string(), old_record.clone());
                            }
                            Err(_) => problems.push(
                                "restore in-memory v-kernel record: lock poisoned".to_string(),
                            ),
                        }
                        if problems.is_empty() {
                            if let Err(restart) = kernel.start_vkernel_locked(vk_id) {
                                problems.push(format!("restart previous runtime: {restart}"));
                            }
                        } else {
                            problems.push(
                                "previous runtime not restarted because record rollback failed"
                                    .to_string(),
                            );
                        }
                    }
                    Err(restore_error) => {
                        problems.push(format!("restore v-kernel record: {restore_error}"));
                        problems.push(format!(
                            "previous runtime not restarted; in-memory record remains {operation} state"
                        ));
                    }
                }
                let detail = if problems.is_empty() {
                    format!("{operation} failed and rolled back: {error}")
                } else {
                    format!(
                        "{operation} failed: {error}; rollback problems: {}",
                        problems.join("; ")
                    )
                };
                let outcome = if problems.is_empty() {
                    "rollback"
                } else {
                    "rollback_failed"
                };
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    outcome,
                    &detail,
                );
                if problems.is_empty() {
                    return Err(error);
                }
                return Err(CoreError::kernel("ROLLBACK_FAILED", detail));
            }
        }
        if !was_running {
            // A successful preflight replaces any stale failure from an older
            // start attempt; phase should no longer report that obsolete error.
            kernel.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
        }
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            operation,
            plugin_id,
            None,
            None,
            "ok",
            &format!("plugins={}", updated_record.plugins.join(",")),
        );
        Ok(())
    }

    /// Attempts the hot reconcile path for a running instance. Returns
    /// `Ok(true)` when the change was applied (or was a runtime no-op) and
    /// `Ok(false)` when the caller must fall back to stop/rebuild.
    fn try_hot_reconcile(
        &self,
        vk_id: &VKernelId,
        old_record: &VKernelRecord,
        updated_record: &VKernelRecord,
        operation: &str,
        plugin_id: &str,
    ) -> Result<bool, CoreError> {
        let Some(runtime_view) = self.kernel.runtime_for(vk_id) else {
            return Ok(false);
        };
        if old_record.kernel_services != updated_record.kernel_services
            || old_record.enabled != updated_record.enabled
            || old_record.kernel_base_revision != updated_record.kernel_base_revision
        {
            return Ok(false);
        }
        let old_set: HashSet<&str> = old_record.plugins.iter().map(String::as_str).collect();
        let new_set: HashSet<&str> = updated_record.plugins.iter().map(String::as_str).collect();
        let added: Vec<String> = updated_record
            .plugins
            .iter()
            .filter(|id| !old_set.contains(id.as_str()))
            .cloned()
            .collect();
        let removed: Vec<String> = old_record
            .plugins
            .iter()
            .filter(|id| !new_set.contains(id.as_str()))
            .cloned()
            .collect();
        let changed: Vec<String> = old_record
            .plugins
            .iter()
            .filter(|id| {
                new_set.contains(id.as_str())
                    && old_record.pins.get(id.as_str()) != updated_record.pins.get(id.as_str())
            })
            .cloned()
            .collect();
        if added.is_empty() && removed.is_empty() && changed.is_empty() {
            self.persist_hot_record_only(vk_id, updated_record, operation, plugin_id)?;
            return Ok(true);
        }
        let single_add = added.len() == 1 && removed.is_empty() && changed.is_empty();
        let single_remove = removed.len() == 1 && added.is_empty() && changed.is_empty();
        let single_replace = changed.len() == 1 && added.is_empty() && removed.is_empty();
        if !(single_add || single_remove || single_replace) {
            return Ok(false);
        }
        // Precompute the updated selection plan (resolve pins, requirements,
        // virtual plugin plan) before touching the live runtime so validation
        // errors leave the old runtime and record untouched.
        let new_plan = match self.prepare_vkernel_plan(updated_record) {
            Ok(plan) => plan,
            Err(error) => {
                let _ = self.core().audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    error.kernel_code().unwrap_or("error"),
                    &error.to_string(),
                );
                return Err(error);
            }
        };
        if single_add {
            self.hot_add_plugin(
                vk_id,
                old_record,
                updated_record,
                operation,
                plugin_id,
                &runtime_view,
                &new_plan,
            )?;
            return Ok(true);
        }
        if single_remove {
            let removed_id = &removed[0];
            return self.hot_remove_plugin(
                vk_id,
                old_record,
                updated_record,
                operation,
                plugin_id,
                removed_id,
                &runtime_view,
                &new_plan,
            );
        }
        let changed_id = &changed[0];
        self.hot_replace_plugin(
            vk_id,
            old_record,
            updated_record,
            operation,
            plugin_id,
            changed_id,
            &runtime_view,
            &new_plan,
        )?;
        Ok(true)
    }

    fn persist_hot_record_only(
        &self,
        vk_id: &VKernelId,
        updated_record: &VKernelRecord,
        operation: &str,
        plugin_id: &str,
    ) -> Result<(), CoreError> {
        let core = self.core();
        if let Err(error) = core.control.save_vkernel(updated_record) {
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                "error",
                &format!("{operation} failed to write record: {error}"),
            );
            return Err(error);
        }
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            operation,
            plugin_id,
            None,
            None,
            "ok",
            &format!("plugins={}", updated_record.plugins.join(",")),
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn hot_add_plugin(
        &self,
        vk_id: &VKernelId,
        old_record: &VKernelRecord,
        updated_record: &VKernelRecord,
        operation: &str,
        plugin_id: &str,
        runtime_view: &Arc<VKernelRuntime>,
        new_plan: &VKernelRuntimePlan,
    ) -> Result<(), CoreError> {
        let core = self.core();
        let runtime = runtime_view.runtime.clone();
        let entry = new_plan.entries.get(plugin_id).ok_or_else(|| {
            CoreError::kernel(
                "PIN_MISMATCH",
                format!("plugin {plugin_id} has no resolved entry in updated v-kernel record"),
            )
        })?;
        if let Err(error) = self.enforce_scope_trust(vk_id, entry) {
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                error.kernel_code().unwrap_or("error"),
                &error.to_string(),
            );
            return Err(error);
        }
        let mut loaded_after = runtime_view.plugins.clone();
        if !loaded_after.iter().any(|id| id == plugin_id) {
            loaded_after.push(plugin_id.to_string());
        }
        let mounts = self.compute_mounts(new_plan, &loaded_after);
        let permissions = match self.compute_permissions(vk_id, new_plan, &loaded_after) {
            Ok(permissions) => permissions,
            Err(error) => {
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    error.kernel_code().unwrap_or("error"),
                    &error.to_string(),
                );
                return Err(error);
            }
        };
        let system = entry.trust_class == "system";
        let spec = build_plugin_spec(entry, system);
        if let Err(error) = self.load_entry_into_runtime(&runtime, entry, spec, &[], plugin_id) {
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                error.kernel_code().unwrap_or("error"),
                &error.to_string(),
            );
            return Err(error);
        }
        runtime.replace_plugin_mounts(mounts.clone());
        runtime.replace_permissions(permissions);
        if let Err(error) = core.control.save_vkernel(updated_record) {
            // Roll the live runtime back to the old selection: unload the
            // added plugin and restore old mounts/permissions.
            let _ = runtime.unload_plugin(plugin_id, false);
            if let Ok(old_plan) = self.prepare_vkernel_plan(old_record) {
                runtime
                    .replace_plugin_mounts(self.compute_mounts(&old_plan, &runtime_view.plugins));
                if let Ok(old_permissions) =
                    self.compute_permissions(vk_id, &old_plan, &runtime_view.plugins)
                {
                    runtime.replace_permissions(old_permissions);
                }
            }
            let detail = format!("{operation} failed to write record: {error}");
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                "error",
                &detail,
            );
            return Err(error);
        }
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        self.store_runtime_view(
            vk_id,
            runtime,
            runtime_view.started_at_ms,
            loaded_after,
            mounts,
            runtime_view.virtual_plugins.clone(),
        )?;
        self.kernel
            .set_live_state(vk_id.as_str(), VKernelLiveState::Running);
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            operation,
            plugin_id,
            None,
            None,
            "ok",
            &format!("plugins={}", updated_record.plugins.join(",")),
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn hot_remove_plugin(
        &self,
        vk_id: &VKernelId,
        old_record: &VKernelRecord,
        updated_record: &VKernelRecord,
        operation: &str,
        plugin_id: &str,
        removed_id: &str,
        runtime_view: &Arc<VKernelRuntime>,
        new_plan: &VKernelRuntimePlan,
    ) -> Result<bool, CoreError> {
        let core = self.core();
        let runtime = runtime_view.runtime.clone();
        if !runtime_view.plugins.iter().any(|id| id == removed_id) {
            return Ok(false);
        }
        let loaded_after: Vec<String> = runtime_view
            .plugins
            .iter()
            .filter(|id| id.as_str() != removed_id)
            .cloned()
            .collect();
        let mounts = self.compute_mounts(new_plan, &loaded_after);
        let permissions = match self.compute_permissions(vk_id, new_plan, &loaded_after) {
            Ok(permissions) => permissions,
            Err(error) => {
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    error.kernel_code().unwrap_or("error"),
                    &error.to_string(),
                );
                return Err(error);
            }
        };
        if runtime.unload_plugin(removed_id, false).is_err() {
            // Fall back to the full rebuild path when the runtime refused the
            // unload; no record has been persisted yet.
            return Ok(false);
        }
        runtime.replace_plugin_mounts(mounts.clone());
        runtime.replace_permissions(permissions);
        if let Err(error) = core.control.save_vkernel(updated_record) {
            let mut problems = Vec::new();
            if let Err(restore) = self.restore_plugin_from_record(&runtime, old_record, removed_id)
            {
                problems.push(format!("reload removed plugin: {restore}"));
            }
            if let Ok(old_plan) = self.prepare_vkernel_plan(old_record) {
                runtime
                    .replace_plugin_mounts(self.compute_mounts(&old_plan, &runtime_view.plugins));
                if let Ok(old_permissions) =
                    self.compute_permissions(vk_id, &old_plan, &runtime_view.plugins)
                {
                    runtime.replace_permissions(old_permissions);
                }
            } else {
                problems.push("recompute old mounts/permissions".to_string());
            }
            let detail = if problems.is_empty() {
                format!("{operation} failed and rolled back: {error}")
            } else {
                format!(
                    "{operation} failed to write record: {error}; rollback problems: {}",
                    problems.join("; ")
                )
            };
            let outcome = if problems.is_empty() {
                "rollback"
            } else {
                "rollback_failed"
            };
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                outcome,
                &detail,
            );
            if problems.is_empty() {
                return Err(error);
            }
            return Err(CoreError::kernel("ROLLBACK_FAILED", detail));
        }
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        self.store_runtime_view(
            vk_id,
            runtime,
            runtime_view.started_at_ms,
            loaded_after,
            mounts,
            runtime_view.virtual_plugins.clone(),
        )?;
        self.kernel
            .set_live_state(vk_id.as_str(), VKernelLiveState::Running);
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            operation,
            plugin_id,
            None,
            None,
            "ok",
            &format!("plugins={}", updated_record.plugins.join(",")),
        );
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn hot_replace_plugin(
        &self,
        vk_id: &VKernelId,
        old_record: &VKernelRecord,
        updated_record: &VKernelRecord,
        operation: &str,
        plugin_id: &str,
        changed_id: &str,
        runtime_view: &Arc<VKernelRuntime>,
        new_plan: &VKernelRuntimePlan,
    ) -> Result<(), CoreError> {
        let core = self.core();
        let runtime = runtime_view.runtime.clone();
        let entry = new_plan.entries.get(changed_id).ok_or_else(|| {
            CoreError::kernel(
                "PIN_MISMATCH",
                format!("plugin {changed_id} has no resolved entry in updated v-kernel record"),
            )
        })?;
        if let Err(error) = self.enforce_scope_trust(vk_id, entry) {
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                error.kernel_code().unwrap_or("error"),
                &error.to_string(),
            );
            return Err(error);
        }
        if let Err(error) = self.verify_entry_library(entry, changed_id) {
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                error.kernel_code().unwrap_or("error"),
                &error.to_string(),
            );
            return Err(error);
        }
        let request = self.reload_request_for(entry)?;
        let loaded_after = runtime_view.plugins.clone();
        let mounts = self.compute_mounts(new_plan, &loaded_after);
        let permissions = match self.compute_permissions(vk_id, new_plan, &loaded_after) {
            Ok(permissions) => permissions,
            Err(error) => {
                let _ = core.audit_event(
                    vk_id.as_str(),
                    "kernel",
                    operation,
                    plugin_id,
                    None,
                    None,
                    error.kernel_code().unwrap_or("error"),
                    &error.to_string(),
                );
                return Err(error);
            }
        };
        if let Err(error) = runtime.reload_plugin(request) {
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                error.kernel_code().unwrap_or("error"),
                &error.to_string(),
            );
            return Err(error);
        }
        runtime.replace_plugin_mounts(mounts.clone());
        runtime.replace_permissions(permissions);
        if let Err(error) = core.control.save_vkernel(updated_record) {
            let mut problems = Vec::new();
            if let Err(restore) = self.restore_replaced_plugin(&runtime, old_record, changed_id) {
                problems.push(format!("reload previous plugin pin: {restore}"));
            }
            if let Ok(old_plan) = self.prepare_vkernel_plan(old_record) {
                runtime
                    .replace_plugin_mounts(self.compute_mounts(&old_plan, &runtime_view.plugins));
                if let Ok(old_permissions) =
                    self.compute_permissions(vk_id, &old_plan, &runtime_view.plugins)
                {
                    runtime.replace_permissions(old_permissions);
                }
            } else {
                problems.push("recompute old mounts/permissions".to_string());
            }
            let detail = if problems.is_empty() {
                format!("{operation} failed and rolled back: {error}")
            } else {
                format!(
                    "{operation} failed to write record: {error}; rollback problems: {}",
                    problems.join("; ")
                )
            };
            let outcome = if problems.is_empty() {
                "rollback"
            } else {
                "rollback_failed"
            };
            let _ = core.audit_event(
                vk_id.as_str(),
                "kernel",
                operation,
                plugin_id,
                None,
                None,
                outcome,
                &detail,
            );
            if problems.is_empty() {
                return Err(error);
            }
            return Err(CoreError::kernel("ROLLBACK_FAILED", detail));
        }
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        self.store_runtime_view(
            vk_id,
            runtime,
            runtime_view.started_at_ms,
            loaded_after,
            mounts,
            runtime_view.virtual_plugins.clone(),
        )?;
        self.kernel
            .set_live_state(vk_id.as_str(), VKernelLiveState::Running);
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            operation,
            plugin_id,
            None,
            None,
            "ok",
            &format!("plugins={}", updated_record.plugins.join(",")),
        );
        Ok(())
    }

    fn store_runtime_view(
        &self,
        vk_id: &VKernelId,
        runtime: Arc<Runtime>,
        started_at_ms: u64,
        plugins: Vec<String>,
        mounts: HashMap<String, String>,
        virtual_plugins: Vec<VKernelVirtualPlugin>,
    ) -> Result<(), CoreError> {
        let view = VKernelRuntime {
            runtime,
            vk_id: vk_id.clone(),
            started_at_ms,
            plugins,
            mounts,
            virtual_plugins,
        };
        self.kernel
            .runtimes
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), Arc::new(view));
        Ok(())
    }

    fn compute_mounts(
        &self,
        plan: &VKernelRuntimePlan,
        loaded: &[String],
    ) -> HashMap<String, String> {
        let entries = plan.combined_entries(self.core());
        let mut mounts = HashMap::new();
        for plugin_id in loaded {
            if let Some(entry) = entries.get(plugin_id) {
                if let Some(mount) = &entry.manifest.plugin.mount {
                    if let Some(normalized) = normalize_path(mount) {
                        mounts.insert(plugin_id.clone(), normalized);
                    }
                }
            } else if let Some(handler) = plan
                .virtual_plan
                .handlers
                .iter()
                .find(|item| &item.plugin_id == plugin_id)
            {
                if let Some(normalized) = normalize_path(&handler.display_mount) {
                    mounts.insert(plugin_id.clone(), normalized);
                }
            }
        }
        mounts
    }

    fn compute_permissions(
        &self,
        vk_id: &VKernelId,
        plan: &VKernelRuntimePlan,
        loaded: &[String],
    ) -> Result<PermissionStore, CoreError> {
        let core = self.core();
        let entries = plan.combined_entries(core);
        let mut permissions = core
            .grants
            .lock()
            .map_err(lock_error)?
            .get(vk_id.as_str())
            .cloned()
            .unwrap_or_default();
        for plugin_id in loaded {
            if let Some(entry) = entries.get(plugin_id) {
                for service in entry.manifest.effective_services(None) {
                    for role in ["cli", "host"] {
                        permissions.grant(role, service.effective_path.clone());
                        permissions.grant(role, service.logical_path.clone());
                    }
                }
                self.apply_scope_default_grants(vk_id, entry, &mut permissions)?;
            } else if let Some(handler) = plan
                .virtual_plan
                .handlers
                .iter()
                .find(|item| &item.plugin_id == plugin_id)
            {
                for service in &handler.spec.services {
                    for role in ["cli", "host"] {
                        permissions.grant(role, service.clone());
                    }
                }
            }
        }
        Ok(permissions)
    }

    /// Builds a reload request for one pinned plugin of a v-kernel; used by
    /// the scope-attribute trigger to hot-move a plugin between execution
    /// targets without stopping the instance.
    pub(crate) fn reload_request_for_plugin(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
    ) -> Result<ReloadRequest, CoreError> {
        let record = self.core().vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let pin: &VKernelPin = record.pins.get(plugin_id).ok_or_else(|| {
            CoreError::kernel(
                "PIN_MISMATCH",
                format!("plugin {plugin_id} has no pinned artifact in v-kernel metadata"),
            )
        })?;
        let entry = self.core().resolve_pinned_entry(plugin_id, pin)?;
        self.verify_entry_library(&entry, plugin_id)?;
        self.reload_request_for(&entry)
    }

    fn reload_request_for(&self, entry: &CatalogEntry) -> Result<ReloadRequest, CoreError> {
        let manifest = &entry.manifest;
        let effective = manifest.effective_services(None);
        let library = entry.library_path()?;
        Ok(ReloadRequest {
            plugin_id: manifest.plugin.id.clone(),
            services: effective
                .iter()
                .map(|service| service.effective_path.clone())
                .collect(),
            logical_services: effective
                .iter()
                .map(|service| service.logical_path.clone())
                .collect(),
            imports: Some(
                manifest
                    .imports
                    .iter()
                    .map(|import| import.path.clone())
                    .collect(),
            ),
            library_path: library.to_string_lossy().into_owned(),
            config: Vec::new(),
            version: manifest.plugin.version.clone(),
            declared_mount: manifest.plugin.mount.clone(),
            mount: manifest.plugin.mount.clone(),
            interface_hash: manifest.interface_hash(),
            state_schema: manifest.plugin.state_schema,
            priority: manifest.plugin.priority,
            concurrency: manifest.plugin.concurrency.max(1),
            system: entry.trust_class == "system",
            backend: manifest.plugin.backend.clone(),
            interfaces: interface_catalog(manifest, None),
        })
    }

    fn restore_plugin_from_record(
        &self,
        runtime: &Arc<Runtime>,
        record: &VKernelRecord,
        plugin_id: &str,
    ) -> Result<(), CoreError> {
        let pin: &VKernelPin = record.pins.get(plugin_id).ok_or_else(|| {
            CoreError::kernel(
                "PIN_MISMATCH",
                format!("plugin {plugin_id} has no pinned artifact in v-kernel metadata"),
            )
        })?;
        let entry = self.core().resolve_pinned_entry(plugin_id, pin)?;
        let system = entry.trust_class == "system";
        let spec = build_plugin_spec(&entry, system);
        self.load_entry_into_runtime(runtime, &entry, spec, &[], plugin_id)
    }

    fn restore_replaced_plugin(
        &self,
        runtime: &Arc<Runtime>,
        record: &VKernelRecord,
        plugin_id: &str,
    ) -> Result<(), CoreError> {
        let pin: &VKernelPin = record.pins.get(plugin_id).ok_or_else(|| {
            CoreError::kernel(
                "PIN_MISMATCH",
                format!("plugin {plugin_id} has no pinned artifact in v-kernel metadata"),
            )
        })?;
        let entry = self.core().resolve_pinned_entry(plugin_id, pin)?;
        self.verify_entry_library(&entry, plugin_id)?;
        let request = self.reload_request_for(&entry)?;
        runtime.reload_plugin(request).map(|_| ())
    }

    /// Upgrades one v-kernel's plugin pins/selection to a repository revision
    /// (default head). Stopped-only (enforced before calling); record
    /// persistence and audit go through the same controller as every other
    /// v-kernel selection change.
    pub(crate) fn upgrade_vkernel_locked(
        &self,
        vk_id: &VKernelId,
        revision: Option<u64>,
        plugins: Option<Vec<String>>,
    ) -> Result<(), CoreError> {
        let core = self.core();
        let record = core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.kernel.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before upgrade"),
            ));
        }
        let repo = match Repo::open_data_dir(&core.profile.data_dir) {
            Ok(repo) => repo,
            Err(RepoError::NotInitialized { .. }) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_NOT_INITIALIZED",
                    "kernel repository is not initialized",
                ))
            }
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        };
        let target_revision = match revision {
            Some(revision) => revision,
            None => {
                repo.head()
                    .map_err(|error| CoreError::kernel("KERNEL_REPO_CORRUPT", error.to_string()))?
                    .revision
            }
        };
        let catalog = repo.list_entries(Some(target_revision)).map_err(|error| {
            CoreError::kernel("PIN_MISMATCH", format!("load repository revision: {error}"))
        })?;
        let entries: BTreeMap<String, clevis_repo::Entry> = catalog
            .entries
            .into_iter()
            .map(|entry| (entry.plugin_id.clone(), entry))
            .collect();
        let plugins = normalize_plugins(&plugins.unwrap_or_else(|| record.plugins.clone()))?;
        let meta = core.meta.lock().map_err(lock_error)?.clone();
        let available = core.available_kernel_service_versions();
        let mut pins = BTreeMap::new();
        for plugin_id in &plugins {
            let entry = entries.get(plugin_id).ok_or_else(|| {
                CoreError::kernel(
                    "PLUGIN_NOT_FOUND",
                    format!("plugin {plugin_id} is not present in repository revision {target_revision}"),
                )
            })?;
            if entry.layer != Layer::VKernel {
                return Err(CoreError::kernel(
                    "LAYER_MISMATCH",
                    format!(
                        "plugin {plugin_id} declares layer {} in revision {target_revision}",
                        entry.layer
                    ),
                ));
            }
            let verified = repo.verify_package(entry).map_err(|error| {
                CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("verify package for {plugin_id}: {error}"),
                )
            })?;
            let manifest = Manifest::load(&verified.manifest_path).map_err(|error| {
                CoreError::kernel(
                    "MANIFEST_INVALID",
                    format!("load manifest for {plugin_id}: {error}"),
                )
            })?;
            if manifest.plugin.id != *plugin_id
                || manifest.plugin.layer != entry.layer
                || format!("{:016x}", manifest.interface_hash()) != entry.interface_hash
                || manifest.plugin.state_schema != entry.state_schema
            {
                return Err(CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("package manifest for {plugin_id} disagrees with repository entry"),
                ));
            }
            let catalog_entry = CatalogEntry {
                plugin_id: plugin_id.clone(),
                layer: manifest.plugin.layer,
                trust_class: entry.trust_class.as_str().to_string(),
                manifest_sha256: entry.manifest_sha256.clone(),
                artifact_sha256: Some(entry.artifact_sha256.clone()),
                library_path: Some(verified.artifact_path),
                manifest,
            };
            validate_requirements(
                &catalog_entry,
                &record.kernel_services,
                &meta.kernel_services,
                &available,
            )?;
            pins.insert(
                plugin_id.clone(),
                VKernelPin {
                    layer: entry.layer.as_str().to_string(),
                    artifact_sha256: entry.artifact_sha256.clone(),
                    manifest_sha256: entry.manifest_sha256.clone(),
                    interface_hash: entry.interface_hash.clone(),
                    state_schema: entry.state_schema,
                    trust_class: entry.trust_class.as_str().to_string(),
                },
            );
        }
        let updated = VKernelRecord {
            format_version: record.format_version,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: meta.base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins,
            pins,
            store_binding: record.store_binding.clone(),
            repo_revision: Some(target_revision),
            rollback: Some(VKernelRollback {
                pins: record.pins.clone(),
                plugins: record.plugins.clone(),
                repo_revision: record.repo_revision,
            }),
        };
        core.control.save_vkernel(&updated)?;
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated);
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.upgrade",
            vk_id.as_str(),
            None,
            None,
            "ok",
            &format!("revision={target_revision}"),
        );
        Ok(())
    }

    /// Restores the previous pinned selection saved by `upgrade_vkernel`.
    pub(crate) fn rollback_vkernel_locked(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let core = self.core();
        let record = core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.kernel.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before rollback"),
            ));
        }
        let rollback = record.rollback.clone().ok_or_else(|| {
            CoreError::kernel(
                "NO_ROLLBACK_POINT",
                format!("v-kernel {vk_id} has no previous pin generation to roll back to"),
            )
        })?;
        let updated = VKernelRecord {
            format_version: record.format_version,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: record.kernel_base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins: rollback.plugins.clone(),
            pins: rollback.pins.clone(),
            store_binding: record.store_binding.clone(),
            repo_revision: rollback.repo_revision,
            rollback: None,
        };
        core.control.save_vkernel(&updated)?;
        core.vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated);
        let _ = core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.rollback",
            vk_id.as_str(),
            None,
            None,
            "ok",
            "",
        );
        Ok(())
    }
}
