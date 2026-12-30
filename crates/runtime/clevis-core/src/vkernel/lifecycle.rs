use clevis_bridge_protocol::{BridgeClient, BRIDGE_PLUGIN_ID};
use clevis_kernel_api::VKernelId;
use clevis_manifest::{is_path_within, normalize_path, Layer};
use clevis_rpc::{
    interface_catalog, PermissionStore, RpcRequest, RpcResponse, VKernelInfo, VKernelListResponse,
    VKernelPinSummary,
};
use clevis_trust::verify_library;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::super::kernel::catalog::CatalogEntry;
use super::super::kernel::context::{CallOrigin, KernelCallContext};
use super::super::kernel::mapping::{StoreBinding, TableBinding, TombstonedBlob};
use super::super::kernel::meta::{
    StoreBindingRef, VKernelRecord, KERNEL_META_FORMAT_VERSION, VKERNEL_RECORD_FORMAT_VERSION,
};
use super::super::kernel::{
    normalize_plugins, normalize_services, Kernel, VKernelHandle, VKernelLiveState, VKernelSpec,
};
use super::super::{CoreError, PluginSpec, Runtime, StateStore};
use super::runtime::VKernelRuntime;
use super::state::KernelMappedStateStore;
use super::virtual_plugins::{
    build_virtual_artifact_spec, instantiate_virtual_handler, plan_virtual_plugins,
    virtual_asset_meta_from_entry, BACKING_ARTIFACT, ORIGIN_BOOTSTRAP, ORIGIN_VIRTUAL,
};

const INTERNAL_NAMESPACE: &str = "kernel";
const STATE_TABLE: &str = "_state";
const CONFIG_TABLE: &str = "_config";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn lock_error<T>(_: T) -> CoreError {
    CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned")
}

impl Kernel {
    /// Returns whether the kernel plugin catalog currently contains `plugin_id`.
    pub fn catalog_contains_plugin(&self, plugin_id: &str) -> bool {
        self.core.catalog_entry(plugin_id).is_some()
    }

    pub fn create_vkernel(&self, spec: VKernelSpec) -> Result<VKernelId, CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let vk_id = VKernelId::parse(&spec.id).map_err(|error| {
            CoreError::kernel(
                "VKERNEL_ID_INVALID",
                format!("invalid v-kernel id {:?}: {error}", spec.id),
            )
        })?;
        if self
            .core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .contains_key(vk_id.as_str())
        {
            return Err(CoreError::kernel(
                "VKERNEL_EXISTS",
                format!("v-kernel {vk_id} already exists"),
            ));
        }
        let services = normalize_services(&spec.kernel_services, "kernel_services")?;
        let plugins = normalize_plugins(&spec.plugins)?;
        let meta = self.core.meta.lock().map_err(lock_error)?.clone();
        for service in &services {
            if !meta
                .kernel_services
                .iter()
                .any(|enabled| enabled == service)
            {
                return Err(CoreError::kernel(
                    "KERNEL_SERVICE_UNAVAILABLE",
                    format!("kernel service {service} is not enabled in kernel.json"),
                ));
            }
        }
        let available_services = self.core.available_kernel_service_versions();
        let mut pins = BTreeMap::new();
        for plugin_id in &plugins {
            let entry = self.core.catalog_entry(plugin_id).ok_or_else(|| {
                CoreError::kernel(
                    "ARTIFACT_MISSING",
                    format!("plugin {plugin_id} is not present in the kernel plugin catalog or repository"),
                )
            })?;
            if entry.layer != Layer::VKernel {
                return Err(CoreError::kernel(
                    "LAYER_MISMATCH",
                    format!(
                        "plugin {plugin_id} declares layer {} and cannot be selected as a v-kernel plugin",
                        entry.layer
                    ),
                ));
            }
            validate_requirements(
                &entry,
                &services,
                &meta.kernel_services,
                &available_services,
            )?;
            let pin = entry.pin()?;
            pins.insert(plugin_id.clone(), pin);
        }
        let display_name = spec
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(vk_id.as_str())
            .to_string();
        let store_uid;
        {
            let mut mapping = self.core.mapping.lock().map_err(lock_error)?;
            let mut next = mapping.clone();
            store_uid = next.allocate_store(now_ms());
            next.vkernel_store_bindings.insert(
                vk_id.as_str().to_string(),
                StoreBinding {
                    store_uid: store_uid.clone(),
                },
            );
            let mut internal_physical = Vec::new();
            for table in [STATE_TABLE, CONFIG_TABLE] {
                let physical_table = next.allocate_physical_table();
                internal_physical.push(physical_table.clone());
                next.logical_table_bindings.push(TableBinding {
                    vk_id: vk_id.as_str().to_string(),
                    namespace: INTERNAL_NAMESPACE.to_string(),
                    logical_table: table.to_string(),
                    store_uid: store_uid.clone(),
                    physical_table,
                    schema_version: 1,
                    columns: Vec::new(),
                });
            }
            if let Err(error) = self.core.stores.create_store(&store_uid) {
                return Err(CoreError::kernel(
                    error.public_code(),
                    error.public_message(),
                ));
            }
            for physical in &internal_physical {
                if let Err(error) = self.core.stores.create_table(
                    &store_uid,
                    physical,
                    clevis_store::TableSchema {
                        version: 1,
                        columns: Vec::new(),
                    },
                ) {
                    let _ = self.core.stores.close_store(&store_uid);
                    let _ = self.core.stores.remove_store(&store_uid);
                    return Err(CoreError::kernel(
                        error.public_code(),
                        error.public_message(),
                    ));
                }
            }
            if let Err(error) = next.save(&self.core.profile.mapping_file()) {
                let _ = self.core.stores.remove_store(&store_uid);
                return Err(error);
            }
            *mapping = next;
        }
        let repo_revision = clevis_repo::Repo::open_data_dir(&self.core.profile.data_dir)
            .ok()
            .and_then(|repo| repo.head().ok())
            .map(|head| head.revision)
            .filter(|revision| *revision > 0);
        let record = VKernelRecord {
            format_version: VKERNEL_RECORD_FORMAT_VERSION,
            id: vk_id.as_str().to_string(),
            display_name,
            enabled: spec.enabled,
            kernel_base_revision: meta.base_revision,
            kernel_services: services,
            plugins,
            pins,
            store_binding: StoreBindingRef {
                store_uid: store_uid.clone(),
            },
            repo_revision,
            rollback: None,
        };
        if let Err(error) = super::super::kernel::meta::write_json_file(
            &self.core.profile.vkernel_file(vk_id.as_str()),
            &record,
            "KERNEL_META_WRITE_FAILED",
        ) {
            // Roll back mapping/store so a half-created v-kernel never exists.
            if let Ok(mut mapping) = self.core.mapping.lock() {
                mapping.vkernel_store_bindings.remove(vk_id.as_str());
                mapping
                    .logical_table_bindings
                    .retain(|binding| binding.vk_id != vk_id.as_str());
                let _ = mapping.save(&self.core.profile.mapping_file());
            }
            let _ = self.core.stores.remove_store(&store_uid);
            return Err(error);
        }
        self.core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), record);
        self.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.create",
            vk_id.as_str(),
            Some(&store_uid),
            None,
            "ok",
            "",
        );
        Ok(vk_id)
    }

    pub fn start_vkernel(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        self.start_vkernel_locked(vk_id)
    }

    pub(crate) fn start_vkernel_locked(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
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
        if self.runtime_for(vk_id).is_some() {
            return Ok(());
        }
        let built = self.build_runtime(&record);
        match built {
            Ok(runtime) => {
                self.runtimes
                    .lock()
                    .map_err(lock_error)?
                    .insert(vk_id.as_str().to_string(), Arc::new(runtime));
                self.set_live_state(vk_id.as_str(), VKernelLiveState::Running);
                let _ = self.core.audit_event(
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
                self.set_live_state(vk_id.as_str(), VKernelLiveState::Failed(error.to_string()));
                let _ = self.core.audit_event(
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

    pub fn stop_vkernel(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        self.stop_vkernel_locked(vk_id)
    }

    pub(crate) fn stop_vkernel_locked(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let runtime = self
            .runtimes
            .lock()
            .map_err(lock_error)?
            .remove(vk_id.as_str());
        let Some(runtime) = runtime else {
            self.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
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
                self.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
                let _ = self.core.audit_event(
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
                self.set_live_state(vk_id.as_str(), VKernelLiveState::Failed(error.to_string()));
                let _ = self.core.audit_event(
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

    pub fn set_vkernel_enabled(&self, vk_id: &VKernelId, enabled: bool) -> Result<(), CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if !enabled && self.runtime_for(vk_id).is_some() {
            self.stop_vkernel_locked(vk_id)?;
        }
        let mut updated = record;
        updated.enabled = enabled;
        super::super::kernel::meta::write_json_file(
            &self.core.profile.vkernel_file(vk_id.as_str()),
            &updated,
            "KERNEL_META_WRITE_FAILED",
        )?;
        self.core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated);
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            if enabled {
                "vkernel.enable"
            } else {
                "vkernel.disable"
            },
            vk_id.as_str(),
            None,
            None,
            "ok",
            "",
        );
        Ok(())
    }

    pub fn delete_vkernel(&self, vk_id: &VKernelId, purge_data: bool) -> Result<(), CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before deleting"),
            ));
        }
        let current = self.core.current.lock().map_err(lock_error)?.clone();
        if current == vk_id.as_str() {
            return Err(CoreError::kernel(
                "VKERNEL_CURRENT_REQUIRES_SWITCH",
                format!(
                    "v-kernel {vk_id} is the current default; switch to another v-kernel first"
                ),
            ));
        }
        let store_uid = record.store_binding.store_uid.clone();
        let removed_blobs;
        {
            let mut mapping = self.core.mapping.lock().map_err(lock_error)?;
            let mut next = mapping.clone();
            if purge_data {
                next.stores.remove(&store_uid);
            } else if let Some(info) = next.stores.get_mut(&store_uid) {
                info.state = "tombstoned".to_string();
            }
            if purge_data {
                next.stores.remove(&store_uid);
            } else if let Some(info) = next.stores.get_mut(&store_uid) {
                info.state = "tombstoned".to_string();
                info.tombstoned_at_ms = Some(now_ms());
            }
            next.vkernel_store_bindings.remove(vk_id.as_str());
            next.logical_table_bindings
                .retain(|binding| binding.vk_id != vk_id.as_str());
            next.path_namespaces
                .retain(|binding| binding.vk_id != vk_id.as_str());
            removed_blobs = next
                .blob_bindings
                .iter()
                .filter(|binding| binding.vk_id == vk_id.as_str())
                .map(|binding| binding.blob_uid.clone())
                .collect::<Vec<_>>();
            next.blob_bindings
                .retain(|binding| binding.vk_id != vk_id.as_str());
            if purge_data {
                next.tombstoned_blobs
                    .retain(|blob| blob.store_uid != store_uid && blob.vk_id != vk_id.as_str());
            } else {
                let now = now_ms();
                for blob_uid in &removed_blobs {
                    next.tombstoned_blobs.push(TombstonedBlob {
                        store_uid: store_uid.clone(),
                        blob_uid: blob_uid.clone(),
                        vk_id: vk_id.as_str().to_string(),
                        tombstoned_at_ms: now,
                    });
                }
            }
            next.save(&self.core.profile.mapping_file())?;
            *mapping = next;
        }
        if purge_data {
            self.core
                .stores
                .close_store(&store_uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
            for blob_uid in &removed_blobs {
                let _ = self.core.stores.blob_delete(blob_uid);
            }
            self.core
                .stores
                .remove_store(&store_uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        } else {
            self.core
                .stores
                .close_store(&store_uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        }
        if let Ok(mut txs) = self.core.active_txs.lock() {
            txs.retain(|(vk, _), _| vk != vk_id.as_str());
        }
        if let Ok(mut degraded) = self.core.degraded.lock() {
            degraded.remove(vk_id.as_str());
        }
        let path = self.core.profile.vkernel_file(vk_id.as_str());
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_META_WRITE_FAILED",
                    format!("remove v-kernel metadata {}: {error}", path.display()),
                ))
            }
        }
        self.core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .remove(vk_id.as_str());
        self.core
            .grants
            .lock()
            .map_err(lock_error)?
            .remove(vk_id.as_str());
        self.sessions
            .lock()
            .map_err(lock_error)?
            .remove(vk_id.as_str());
        self.live_states
            .lock()
            .map_err(lock_error)?
            .remove(vk_id.as_str());
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.delete",
            vk_id.as_str(),
            if purge_data {
                None
            } else {
                Some(store_uid.as_str())
            },
            None,
            "ok",
            if purge_data {
                "purge_data=true"
            } else {
                "store retained"
            },
        );
        Ok(())
    }

    pub fn switch_current(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        if self.core.vk_record(vk_id).is_none() {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            ));
        }
        let meta = super::super::kernel::meta::CurrentMeta {
            format_version: KERNEL_META_FORMAT_VERSION,
            vkernel: vk_id.as_str().to_string(),
        };
        super::super::kernel::meta::write_json_file(
            &self.core.profile.current_file(),
            &meta,
            "KERNEL_META_WRITE_FAILED",
        )?;
        *self.core.current.lock().map_err(lock_error)? = vk_id.as_str().to_string();
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.switch",
            vk_id.as_str(),
            None,
            None,
            "ok",
            "",
        );
        Ok(())
    }

    pub fn current_vkernel(&self) -> String {
        self.core
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn vkernel_info(&self, vk_id: &VKernelId) -> Result<VKernelInfo, CoreError> {
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        Ok(self.build_info(&record))
    }

    pub fn list_vkernels(&self) -> Result<Vec<VKernelInfo>, CoreError> {
        let records: Vec<VKernelRecord> = self
            .core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .values()
            .cloned()
            .collect();
        Ok(records
            .iter()
            .map(|record| self.build_info(record))
            .collect())
    }

    pub fn list_vkernels_response(&self) -> Result<VKernelListResponse, CoreError> {
        Ok(VKernelListResponse {
            format_version: clevis_rpc::KERNEL_CONTROL_FORMAT_VERSION,
            current: self.current_vkernel(),
            vkernels: self.list_vkernels()?,
        })
    }

    fn build_info(&self, record: &VKernelRecord) -> VKernelInfo {
        let running = self
            .runtimes
            .lock()
            .map(|runtimes| runtimes.contains_key(record.id.as_str()))
            .unwrap_or(false);
        let live = self.live_state(record.id.as_str());
        let (phase, last_error) = if running {
            ("running".to_string(), None)
        } else {
            match live {
                VKernelLiveState::Failed(message) => ("failed".to_string(), Some(message)),
                _ => ("stopped".to_string(), None),
            }
        };
        let current = self
            .core
            .current
            .lock()
            .map(|value| value.as_str() == record.id.as_str())
            .unwrap_or(false);
        let pins = record
            .pins
            .iter()
            .map(|(plugin_id, pin)| {
                (
                    plugin_id.clone(),
                    VKernelPinSummary {
                        layer: pin.layer.clone(),
                        artifact_sha256: pin.artifact_sha256.clone(),
                        manifest_sha256: pin.manifest_sha256.clone(),
                        interface_hash: pin.interface_hash.clone(),
                        state_schema: pin.state_schema,
                        trust_class: pin.trust_class.clone(),
                    },
                )
            })
            .collect();
        let degraded = self
            .core
            .degraded
            .lock()
            .ok()
            .and_then(|degraded| degraded.get(record.id.as_str()).cloned());
        let (phase, last_error) = if let Some(error) = degraded {
            ("degraded".to_string(), Some(error))
        } else {
            (phase, last_error)
        };
        VKernelInfo {
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            running,
            phase,
            current,
            kernel_base_revision: record.kernel_base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins: record.plugins.clone(),
            pins,
            last_error,
        }
    }

    fn build_runtime(&self, record: &VKernelRecord) -> Result<VKernelRuntime, CoreError> {
        let vk_id = record.vk_id()?;
        let meta = self.core.meta.lock().map_err(lock_error)?.clone();
        let available_services = self.core.available_kernel_service_versions();
        let mut entries: BTreeMap<String, CatalogEntry> = BTreeMap::new();
        for plugin_id in &record.plugins {
            let expected = record.pins.get(plugin_id).ok_or_else(|| {
                CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("plugin {plugin_id} has no pinned artifact in v-kernel metadata"),
                )
            })?;
            let entry = self.core.resolve_pinned_entry(plugin_id, expected)?;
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
        let plan = plan_virtual_plugins(&self.core, record)?;
        let state_store: Arc<dyn StateStore> = Arc::new(KernelMappedStateStore::new(
            self.core.clone(),
            vk_id.clone(),
        ));
        let runtime = Arc::new(
            Runtime::with_policy(
                PermissionStore::default(),
                Duration::from_millis(self.core.profile.retire_delay_ms),
                Duration::from_millis(self.core.profile.drain_timeout_ms),
            )
            .with_library_cache(self.core.library_cache.clone())
            .with_state_store(state_store)
            .with_kernel(self.core.clone(), vk_id.clone()),
        );
        // Virtual system plugins may call interfaces supplied by another
        // virtual plugin of the same v-kernel (for example storage importing
        // /system/nexusdb/record). Ordinary plugins and store demos still need
        // an explicit grant recorded by the kernel admin.
        runtime.replace_inherited_permissions(plan.inherited_permissions());
        let order = order_plugins(&entries, &record.plugins);
        let mut loaded = Vec::new();
        let mut loaded_ids: HashSet<String> = HashSet::new();
        let mut virtual_plugins = Vec::new();
        // Worker-host coexistence: when the system `plugin-bridge` artifact is
        // present in the catalog, give this v-kernel a private bridge socket
        // and token, load the plugin before any selected plugin and
        // install its BridgeClient. Policy and worker groups therefore stay
        // isolated per v-kernel; without the artifact the runtime is unchanged.
        let bridge = self.bootstrap_vkernel_bridge(&runtime, &vk_id, &entries)?;
        let bridge_loaded = bridge.is_some();
        if let Some(bridge) = &bridge {
            entries.insert(BRIDGE_PLUGIN_ID.to_string(), bridge.entry.clone());
            loaded.push(BRIDGE_PLUGIN_ID.to_string());
            loaded_ids.insert(BRIDGE_PLUGIN_ID.to_string());
            let meta = plan.meta_for(BRIDGE_PLUGIN_ID).cloned().unwrap_or_else(|| {
                virtual_asset_meta_from_entry(&bridge.entry, ORIGIN_BOOTSTRAP, BACKING_ARTIFACT)
            });
            virtual_plugins.push(meta.into());
        }
        // Existing v-kernel grants (for example a plugin's own
        // `/common/storage` import) must be visible before plugins load so an
        // automatic `initial` restore hook can call its dependencies during
        // startup. The final block below still adds the standard `cli`/`host`
        // grants for every loaded service.
        let existing_grants = self
            .core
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
        for handler in &plan.handlers {
            if loaded_ids.contains(&handler.plugin_id) {
                continue;
            }
            let implementation =
                instantiate_virtual_handler(handler.kind, self.core.clone(), vk_id.clone());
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
        for artifact in &plan.artifacts {
            let plugin_id = artifact.plugin_id.clone();
            if loaded_ids.contains(&plugin_id) {
                continue;
            }
            let entry = entries
                .get(&plugin_id)
                .cloned()
                .unwrap_or_else(|| artifact.entry.clone());
            let system = entry.trust_class == "system";
            let library = entry.library_path()?;
            if let Err(error) = verify_library(
                library,
                &entry.manifest,
                &self.core.trust_store,
                self.core.trust_policy,
                system,
            ) {
                cleanup_loaded(&runtime, &loaded);
                return Err(CoreError::kernel(
                    "TRUST_DENIED",
                    format!("trust check plugin {plugin_id}: {error}"),
                ));
            }
            let spec = build_virtual_artifact_spec(&entry);
            if let Err(error) = runtime.load_plugin(library, spec, &[]) {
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
            let system = entry.trust_class == "system";
            let library = entry.library_path()?;
            if let Err(error) = verify_library(
                library,
                &entry.manifest,
                &self.core.trust_store,
                self.core.trust_policy,
                system,
            ) {
                cleanup_loaded(&runtime, &loaded);
                return Err(CoreError::kernel(
                    "TRUST_DENIED",
                    format!("trust check plugin {plugin_id}: {error}"),
                ));
            }
            let spec = build_plugin_spec(entry, system);
            if let Err(error) = runtime.load_plugin(library, spec, &[]) {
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
            } else if let Some(handler) = plan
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
        let mut permissions = self
            .core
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
            } else if let Some(handler) = plan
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

    /// Builds a runtime from `record` only to verify that the entire selected
    /// plugin set resolves, passes trust checks and loads successfully, then
    /// tears it down without publishing it or mutating instance metadata. Used
    /// by the kernel bootstrap loader before persisting a stopped instance
    /// update, so a pre-existing bad plugin also fails this fail-closed check.
    pub(crate) fn validate_record_loadable(&self, record: &VKernelRecord) -> Result<(), CoreError> {
        let runtime = self.build_runtime(record)?;
        let socket_path = runtime.runtime.bridge_client().map(|client| {
            let path = client.socket_path().to_path_buf();
            let _ = client.shutdown();
            path
        });
        let shutdown = runtime.runtime.shutdown();
        drop(runtime);
        if let Some(path) = socket_path {
            let _ = fs::remove_file(path);
        }
        shutdown.map_err(|error| {
            CoreError::kernel(
                "RUNTIME_SHUTDOWN_FAILED",
                format!("shutdown preflight runtime: {error}"),
            )
        })?;
        Ok(())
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
        // Reuse the artifact already resolved for an explicit
        // `--plugins ...,plugin-bridge` selection (layer/pin validated),
        // otherwise auto-preload the catalog entry for the implicit path.
        let entry = match entries.get(BRIDGE_PLUGIN_ID) {
            Some(entry) => entry.clone(),
            None => match self.core.catalog_entry(BRIDGE_PLUGIN_ID) {
                Some(entry) => entry,
                None => return Ok(None),
            },
        };
        let system = entry.trust_class == "system";
        let library = entry.library_path()?;
        verify_library(
            library,
            &entry.manifest,
            &self.core.trust_store,
            self.core.trust_policy,
            system,
        )
        .map_err(|error| {
            CoreError::kernel(
                "TRUST_DENIED",
                format!("trust check {BRIDGE_PLUGIN_ID} for v-kernel {vk_id}: {error}"),
            )
        })?;
        let run_dir = self.core.profile.data_dir.join("run");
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
        let spec = build_plugin_spec(&entry, system);
        runtime.load_plugin(library, spec, config.to_string().as_bytes())?;
        runtime.set_bridge_client(BridgeClient::new(socket_path.clone()).with_token(token));
        Ok(Some(VKernelBridgeBootstrap { entry }))
    }

    /// Public kernel-admin/test entry to route a plugin RPC into a v-kernel.
    /// Caller/route permission checks still run inside that v-kernel runtime.
    pub fn invoke_vkernel_rpc(
        &self,
        vk_id: &VKernelId,
        caller: &str,
        request: RpcRequest,
    ) -> Result<RpcResponse, CoreError> {
        self.invoke_in_vkernel(vk_id, caller, request)
    }

    pub(crate) fn invoke_in_vkernel(
        &self,
        vk_id: &VKernelId,
        caller: &str,
        request: RpcRequest,
    ) -> Result<RpcResponse, CoreError> {
        if self.core.vk_record(vk_id).is_none() {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            ));
        }
        let runtime = self.runtime_for(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_RUNNING",
                format!("v-kernel {vk_id} is not running"),
            )
        })?;
        runtime.runtime.invoke(caller, request)
    }

    pub fn grant(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
        service: &str,
    ) -> Result<bool, CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let canonical = clevis_rpc::canonical_grant_path(service).ok_or_else(|| {
            CoreError::kernel(
                "DATA_VALIDATION",
                format!("invalid service grant path: {service}"),
            )
        })?;
        let _ = record;
        let mut grants = self.core.grants.lock().map_err(lock_error)?;
        let store = grants.entry(vk_id.as_str().to_string()).or_default();
        store.grant(plugin_id.to_string(), canonical.clone());
        let effective = store.allows(plugin_id, &canonical);
        let doc = super::super::kernel::meta::GrantsMeta {
            format_version: KERNEL_META_FORMAT_VERSION,
            vkernels: grants.clone(),
        };
        super::super::kernel::meta::write_json_file(
            &self.core.profile.grants_file(),
            &doc,
            "KERNEL_META_WRITE_FAILED",
        )?;
        drop(grants);
        if let Some(runtime) = self.runtime_for(vk_id) {
            runtime
                .runtime
                .grant(plugin_id.to_string(), canonical.clone());
        }
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "cli",
            "vkernel.grant",
            &format!("{plugin_id}:{canonical}"),
            None,
            None,
            "ok",
            "",
        );
        Ok(effective)
    }

    pub fn revoke(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
        service: &str,
    ) -> Result<bool, CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let _ = record;
        let canonical = clevis_rpc::canonical_grant_path(service).ok_or_else(|| {
            CoreError::kernel(
                "DATA_VALIDATION",
                format!("invalid service grant path: {service}"),
            )
        })?;
        let mut grants = self.core.grants.lock().map_err(lock_error)?;
        let store = grants.entry(vk_id.as_str().to_string()).or_default();
        let removed = store.revoke(plugin_id, &canonical);
        let doc = super::super::kernel::meta::GrantsMeta {
            format_version: KERNEL_META_FORMAT_VERSION,
            vkernels: grants.clone(),
        };
        super::super::kernel::meta::write_json_file(
            &self.core.profile.grants_file(),
            &doc,
            "KERNEL_META_WRITE_FAILED",
        )?;
        drop(grants);
        if let Some(runtime) = self.runtime_for(vk_id) {
            runtime.runtime.revoke(plugin_id, &canonical);
        }
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "cli",
            "vkernel.revoke",
            &format!("{plugin_id}:{canonical}"),
            None,
            None,
            "ok",
            if removed {
                "removed=true"
            } else {
                "removed=false"
            },
        );
        Ok(removed)
    }

    /// Kernel management API: persist a plugin config row into this
    /// v-kernel's physical store `_config` logical table (never JSON metadata).
    pub fn vkernel_config_set(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
        value: &[u8],
    ) -> Result<(), CoreError> {
        if self.core.vk_record(vk_id).is_none() {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            ));
        }
        if plugin_id.trim().is_empty() {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "plugin_id must not be empty",
            ));
        }
        let request = clevis_kernel_api::KernelDataRequest::new(
            self.core.next_request_id(),
            clevis_kernel_api::KernelDataOp::ConfigSet {
                value: value.to_vec(),
            },
        );
        let ctx = KernelCallContext {
            vk_id: vk_id.clone(),
            caller_plugin_id: plugin_id.to_string(),
            mount: None,
            origin: CallOrigin::Control,
        };
        let response = self.core.execute_data_request_inner(&ctx, request, None);
        if response.ok {
            Ok(())
        } else {
            let error = response.error.unwrap_or_else(|| {
                clevis_kernel_api::DataError::new(
                    clevis_kernel_api::DataErrorCode::Engine,
                    "kernel config write failed",
                )
            });
            Err(CoreError::kernel(error.code.as_str(), error.message))
        }
    }

    pub fn vkernel_config_get(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        if self.core.vk_record(vk_id).is_none() {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            ));
        }
        let request = clevis_kernel_api::KernelDataRequest::new(
            self.core.next_request_id(),
            clevis_kernel_api::KernelDataOp::ConfigGet,
        );
        let ctx = KernelCallContext {
            vk_id: vk_id.clone(),
            caller_plugin_id: plugin_id.to_string(),
            mount: None,
            origin: CallOrigin::Control,
        };
        let response = self.core.execute_data_request_inner(&ctx, request, None);
        if response.ok {
            Ok(response.payload)
        } else {
            let error = response.error.unwrap_or_else(|| {
                clevis_kernel_api::DataError::new(
                    clevis_kernel_api::DataErrorCode::Engine,
                    "kernel config read failed",
                )
            });
            if error.code == clevis_kernel_api::DataErrorCode::NotFound {
                Ok(None)
            } else {
                Err(CoreError::kernel(error.code.as_str(), error.message))
            }
        }
    }

    /// Kernel management API: delete a plugin config row from the v-kernel's
    /// physical store `_config` logical table. Control metadata JSON is not
    /// modified.
    pub fn vkernel_config_delete(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
    ) -> Result<bool, CoreError> {
        if self.core.vk_record(vk_id).is_none() {
            return Err(CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            ));
        }
        if plugin_id.trim().is_empty() {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "plugin_id must not be empty",
            ));
        }
        let request = clevis_kernel_api::KernelDataRequest::new(
            self.core.next_request_id(),
            clevis_kernel_api::KernelDataOp::ConfigDelete,
        );
        let ctx = KernelCallContext {
            vk_id: vk_id.clone(),
            caller_plugin_id: plugin_id.to_string(),
            mount: None,
            origin: CallOrigin::Control,
        };
        let response = self.core.execute_data_request_inner(&ctx, request, None);
        if response.ok {
            Ok(response
                .payload
                .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
                .unwrap_or(false))
        } else {
            let error = response.error.unwrap_or_else(|| {
                clevis_kernel_api::DataError::new(
                    clevis_kernel_api::DataErrorCode::Engine,
                    "kernel config delete failed",
                )
            });
            Err(CoreError::kernel(error.code.as_str(), error.message))
        }
    }

    pub(crate) fn execute_admin_data_call(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        origin: CallOrigin,
        request: clevis_kernel_api::KernelDataRequest,
    ) -> clevis_kernel_api::KernelDataResponse {
        self.core
            .execute_admin_data_call(vk_id, caller_id, origin, request)
    }

    pub(crate) fn execute_json_data_request(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        origin: CallOrigin,
        json: &str,
    ) -> clevis_kernel_api::KernelDataResponse {
        self.core
            .execute_json_data_request(vk_id, caller_id, origin, json)
    }

    pub(crate) fn execute_data_request_with_detail(
        &self,
        call_ctx: &KernelCallContext,
        request: clevis_kernel_api::KernelDataRequest,
        detail: Option<&str>,
    ) -> clevis_kernel_api::KernelDataResponse {
        self.core
            .execute_data_request_inner(call_ctx, request, detail)
    }

    pub(crate) fn kernel_service_call_impl(
        &self,
        vk_id: &VKernelId,
        caller_id: &str,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        self.core
            .kernel_service_call(vk_id, caller_id, caller_id, None, service, method, payload)
    }

    /// Invokes a plugin inside a v-kernel after validating the kernel-issued
    /// session handle. Used by direct tests/admin checks and cross-handle
    /// rejection tests.
    pub fn invoke_with_handle(
        &self,
        handle: &VKernelHandle,
        caller: &str,
        request: RpcRequest,
    ) -> Result<RpcResponse, CoreError> {
        self.validate_handle(handle)?;
        self.invoke_in_vkernel(&handle.vkernel_id, caller, request)
    }

    pub fn data_call_with_handle(
        &self,
        handle: &VKernelHandle,
        caller: &str,
        request: clevis_kernel_api::KernelDataRequest,
    ) -> Result<clevis_kernel_api::KernelDataResponse, CoreError> {
        self.validate_handle(handle)?;
        Ok(self.execute_admin_data_call(
            &handle.vkernel_id,
            caller,
            CallOrigin::AdminClient,
            request,
        ))
    }
}

struct VKernelBridgeBootstrap {
    entry: CatalogEntry,
}

fn generate_bridge_token() -> Result<String, String> {
    clevis_platform::random::token_hex(32)
        .map_err(|error| format!("generate bridge token: {error}"))
}

fn cleanup_loaded(runtime: &Arc<Runtime>, loaded: &[String]) {
    for plugin_id in loaded.iter().rev() {
        let _ = runtime.unload_plugin(plugin_id, false);
    }
}

pub(crate) fn validate_requirements(
    entry: &CatalogEntry,
    selected_services: &[String],
    enabled_services: &[String],
    available_services: &BTreeMap<String, u32>,
) -> Result<(), CoreError> {
    for requirement in &entry.manifest.plugin.requires {
        if !selected_services
            .iter()
            .any(|service| service == &requirement.service_id)
        {
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!(
                    "plugin {} requires kernel service {} which is not selected by this v-kernel",
                    entry.plugin_id, requirement.service_id
                ),
            ));
        }
        if !enabled_services
            .iter()
            .any(|service| service == &requirement.service_id)
        {
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!(
                    "plugin {} requires kernel service {} which is not enabled by the kernel",
                    entry.plugin_id, requirement.service_id
                ),
            ));
        }
        let Some(available) = available_services.get(&requirement.service_id) else {
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!(
                    "plugin {} requires kernel service {} which is not available",
                    entry.plugin_id, requirement.service_id
                ),
            ));
        };
        if *available < requirement.api_version {
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!(
                    "plugin {} requires kernel service {} API version {}, available version is {available}",
                    entry.plugin_id, requirement.service_id, requirement.api_version
                ),
            ));
        }
    }
    Ok(())
}

fn order_plugins(entries: &BTreeMap<String, CatalogEntry>, selected: &[String]) -> Vec<String> {
    let mut deps: BTreeMap<String, HashSet<String>> = BTreeMap::new();
    let provided: BTreeMap<String, Vec<String>> = entries
        .iter()
        .map(|(id, entry)| {
            let mut paths: Vec<String> = entry
                .manifest
                .effective_services(None)
                .into_iter()
                .map(|service| service.effective_path)
                .collect();
            if let Some(mount) = &entry.manifest.plugin.mount {
                if let Some(normalized) = normalize_path(mount) {
                    paths.push(normalized);
                }
            }
            (id.clone(), paths)
        })
        .collect();
    for id in selected {
        let entry = match entries.get(id) {
            Some(entry) => entry,
            None => continue,
        };
        let mut requires = HashSet::new();
        for import in &entry.manifest.imports {
            let Some(import_path) = normalize_path(&import.path) else {
                continue;
            };
            for (other, paths) in &provided {
                if other == id {
                    continue;
                }
                if paths.iter().any(|provided| {
                    is_path_within(provided, &import_path) || is_path_within(&import_path, provided)
                }) {
                    requires.insert(other.clone());
                }
            }
        }
        deps.insert(id.clone(), requires);
    }
    let mut remaining: Vec<String> = selected.to_vec();
    let mut order = Vec::new();
    while !remaining.is_empty() {
        let mut picked = None;
        for candidate in &remaining {
            let ready = deps
                .get(candidate)
                .map(|required| {
                    required
                        .iter()
                        .all(|dep| !remaining.iter().any(|item| item == dep))
                })
                .unwrap_or(true);
            if ready {
                picked = Some(candidate.clone());
                break;
            }
        }
        match picked {
            Some(id) => {
                remaining.retain(|item| item != &id);
                order.push(id);
            }
            None => {
                // Cycle: load remaining deterministically; import access is
                // enforced at call time, not by load ordering.
                let mut rest = remaining.clone();
                rest.sort();
                order.extend(rest);
                break;
            }
        }
    }
    order
}

pub(crate) fn build_plugin_spec(entry: &CatalogEntry, system: bool) -> PluginSpec {
    let manifest = &entry.manifest;
    let effective = manifest.effective_services(None);
    let services = effective
        .iter()
        .map(|service| service.effective_path.clone())
        .collect();
    let logical_services = effective
        .iter()
        .map(|service| service.logical_path.clone())
        .collect();
    PluginSpec {
        id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        services,
        logical_services,
        imports: manifest
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect(),
        interfaces: interface_catalog(manifest, None),
        declared_mount: manifest.plugin.mount.clone(),
        mount: manifest.plugin.mount.clone(),
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency.max(1),
        system,
        layer: manifest.plugin.layer,
        backend: manifest.plugin.backend.clone(),
        reloadable: true,
        persist_config: !system,
        migrate_from_schema: None,
    }
}
