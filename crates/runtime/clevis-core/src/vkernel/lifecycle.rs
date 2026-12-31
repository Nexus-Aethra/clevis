use clevis_kernel_api::VKernelId;
use clevis_manifest::Layer;
use clevis_rpc::{RpcRequest, RpcResponse, VKernelInfo, VKernelListResponse, VKernelPinSummary};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use super::super::kernel::context::{CallOrigin, KernelCallContext};
use super::super::kernel::mapping::{StoreBinding, TableBinding, TombstonedBlob};
use super::super::kernel::meta::{
    StoreBindingRef, VKernelRecord, KERNEL_META_FORMAT_VERSION, VKERNEL_RECORD_FORMAT_VERSION,
};
use super::super::kernel::{
    normalize_plugins, normalize_services, Kernel, VKernelHandle, VKernelLiveState, VKernelSpec,
};
use super::super::CoreError;
use crate::instance::{validate_requirements, InstanceController};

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
                    format!("kernel service {service} is not enabled in kernel meta"),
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
        let mut mapping_guard = self.core.mapping.lock().map_err(lock_error)?;
        let mut next_mapping = mapping_guard.clone();
        let store_uid = next_mapping.allocate_store(now_ms());
        next_mapping.vkernel_store_bindings.insert(
            vk_id.as_str().to_string(),
            StoreBinding {
                store_uid: store_uid.clone(),
            },
        );
        let mut internal_physical = Vec::new();
        for table in [STATE_TABLE, CONFIG_TABLE] {
            let physical_table = next_mapping.allocate_physical_table();
            internal_physical.push(physical_table.clone());
            next_mapping.logical_table_bindings.push(TableBinding {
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
        if let Err(error) = self
            .core
            .control
            .save_vkernel_and_mapping(&record, &next_mapping)
        {
            // The control-store transaction left mapping and records untouched;
            // discard the freshly created opaque store so no orphan remains.
            let _ = self.core.stores.remove_store(&store_uid);
            return Err(error);
        }
        *mapping_guard = next_mapping;
        drop(mapping_guard);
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
        InstanceController::new(self).start_vkernel_locked(vk_id)
    }

    pub fn stop_vkernel(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        self.stop_vkernel_locked(vk_id)
    }

    pub(crate) fn stop_vkernel_locked(&self, vk_id: &VKernelId) -> Result<(), CoreError> {
        InstanceController::new(self).stop_vkernel_locked(vk_id)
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
        self.core.control.save_vkernel(&updated)?;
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
            self.core
                .control
                .delete_vkernel(vk_id.as_str(), Some(&next))?;
            *mapping = next;
        }
        // The control-store transaction above is authoritative: finish the
        // in-memory cleanup even if releasing the physical store fails so this
        // process and a later reopen agree on the deleted v-kernel. A cleanup
        // failure is surfaced to the caller with an explicit code and audited.
        let mut cleanup_error: Option<CoreError> = None;
        match self.core.stores.close_store(&store_uid) {
            Ok(()) => {
                if purge_data {
                    for blob_uid in &removed_blobs {
                        let _ = self.core.stores.blob_delete(blob_uid);
                    }
                    if let Err(error) = self.core.stores.remove_store(&store_uid) {
                        cleanup_error = Some(CoreError::kernel(
                            "VKERNEL_DELETE_CLEANUP_FAILED",
                            format!(
                                "v-kernel {vk_id} metadata was deleted but its store {store_uid} could not be removed: {} ({})",
                                error.public_message(),
                                error.public_code()
                            ),
                        ));
                    }
                }
            }
            Err(error) => {
                cleanup_error = Some(CoreError::kernel(
                    "VKERNEL_DELETE_CLEANUP_FAILED",
                    format!(
                        "v-kernel {vk_id} metadata was deleted but its store {store_uid} could not be closed: {} ({})",
                        error.public_message(),
                        error.public_code()
                    ),
                ));
            }
        }
        if let Ok(mut txs) = self.core.active_txs.lock() {
            txs.retain(|(vk, _), _| vk != vk_id.as_str());
        }
        if let Ok(mut degraded) = self.core.degraded.lock() {
            degraded.remove(vk_id.as_str());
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
            if cleanup_error.is_some() {
                "degraded"
            } else {
                "ok"
            },
            if cleanup_error.is_some() {
                "control metadata deleted; store cleanup failed"
            } else if purge_data {
                "purge_data=true"
            } else {
                "store retained"
            },
        );
        if let Some(error) = cleanup_error {
            return Err(error);
        }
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
        self.core.control.save_current(&meta)?;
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

    /// Builds a runtime from `record` only to verify that the entire selected
    /// plugin set resolves, passes trust checks and loads successfully, then
    /// tears it down without publishing it or mutating instance metadata. Used
    /// by the kernel bootstrap loader before persisting a stopped instance
    /// update, so a pre-existing bad plugin also fails this fail-closed check.
    /// Loads the system `plugin-bridge` plugin into a freshly built v-kernel
    /// runtime and installs a private [`BridgeClient`].
    ///
    /// Each v-kernel gets its own Unix socket under the opaque runtime `run/`
    /// directory and its own random host token, so bridge
    /// policy and plugin-owned worker processes never cross
    /// v-kernel boundaries. Returns `None` when no `plugin-bridge` artifact is
    /// cataloged (the common kernel-host/unit-test setup).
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
        if plugin_id.trim().is_empty() || plugin_id.contains('\0') {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "plugin_id must not be empty or contain NUL",
            ));
        }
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
        self.core
            .control
            .save_grant(vk_id.as_str(), plugin_id, &canonical)?;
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
        if plugin_id.trim().is_empty() || plugin_id.contains('\0') {
            return Err(CoreError::kernel(
                "DATA_VALIDATION",
                "plugin_id must not be empty or contain NUL",
            ));
        }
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
        let _ = self
            .core
            .control
            .revoke_grant(vk_id.as_str(), plugin_id, &canonical)?;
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
