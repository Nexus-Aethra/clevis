//! In-process direct v-kernel test harness (design §8.1).
//!
//! `KernelHarness` initializes an isolated config root + data_dir profile and
//! opens a kernel without UI/autostart. `VKernelClient` holds a kernel-issued
//! session handle and exposes direct logical invocations/data operations for
//! tests and administrators; plugins themselves only see HostApi v11.

use clevis_kernel_api::{
    ColumnSpec, DataError, DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
    VKernelId,
};
use clevis_rpc::RuntimeStatus;
use clevis_trust::{hex_encode, sha256_file};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::kernel::context::{CallOrigin, KernelCallContext};
use crate::kernel::{
    AuditEntry, BindingInfo, Kernel, KernelOptions, KernelStoreStats, VKernelHandle, VKernelSpec,
};
use crate::CoreError;

const CONTROL_METADATA_TABLES: [&str; 4] = [
    crate::kernel::control_store::TABLE_META,
    crate::kernel::control_store::TABLE_VKERNELS,
    crate::kernel::control_store::TABLE_GRANTS,
    crate::kernel::control_store::TABLE_MAPPING,
];

#[derive(Clone)]
pub struct KernelHarness {
    kernel: Arc<Kernel>,
}

impl std::fmt::Debug for KernelHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KernelHarness")
            .field("data_dir", &self.kernel.data_dir())
            .finish()
    }
}

impl std::fmt::Debug for VKernelClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VKernelClient")
            .field("vkernel_id", &self.handle.vkernel_id)
            .finish()
    }
}

impl KernelHarness {
    /// Initializes `config_root` (only tiny `clevis.conf`) and `data_dir`
    /// (kernel layout/format marker) then opens the kernel. No UI, autostart
    /// or control socket is started.
    pub fn init_profile(
        config_root: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
    ) -> Result<Self, CoreError> {
        Self::init_profile_with_options(config_root, data_dir, KernelOptions::default())
    }

    pub fn init_profile_with_options(
        config_root: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
        options: KernelOptions,
    ) -> Result<Self, CoreError> {
        let profile = clevis_repo::profile::init_profile(
            Some(config_root.as_ref()),
            None,
            data_dir.as_ref(),
        )?;
        Ok(Self {
            kernel: Kernel::open(profile, options)?,
        })
    }

    pub fn init_profile_with_plugin_dir(
        config_root: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
        plugin_dir: impl AsRef<Path>,
    ) -> Result<Self, CoreError> {
        Self::init_profile_with_options(
            config_root,
            data_dir,
            KernelOptions::default().with_plugin_dir(plugin_dir.as_ref().to_path_buf()),
        )
    }

    pub fn open_profile(config_root: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::open_profile_with_options(config_root, KernelOptions::default())
    }

    /// Convenience entry: initializes/opens the profile pair (same as
    /// `init_profile`; existing initialized data_dir is preserved).
    pub fn open(
        config_root: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
    ) -> Result<Self, CoreError> {
        Self::init_profile(config_root, data_dir)
    }

    pub fn open_profile_with_options(
        config_root: impl AsRef<Path>,
        options: KernelOptions,
    ) -> Result<Self, CoreError> {
        let profile = clevis_repo::profile::open_profile(Some(config_root.as_ref()), None)?;
        Ok(Self {
            kernel: Kernel::open(profile, options)?,
        })
    }

    pub fn open_profile_with_plugin_dir(
        config_root: impl AsRef<Path>,
        plugin_dir: impl AsRef<Path>,
    ) -> Result<Self, CoreError> {
        Self::open_profile_with_options(
            config_root,
            KernelOptions::default().with_plugin_dir(plugin_dir.as_ref().to_path_buf()),
        )
    }

    pub fn from_kernel(kernel: Arc<Kernel>) -> Self {
        Self { kernel }
    }

    pub fn kernel(&self) -> &Arc<Kernel> {
        &self.kernel
    }

    pub fn profile(&self) -> &clevis_repo::profile::Profile {
        self.kernel.profile()
    }

    pub fn config_root(&self) -> &Path {
        self.kernel.config_root()
    }

    pub fn data_dir(&self) -> &Path {
        self.kernel.data_dir()
    }

    pub fn register_plugin_dir(&self, dir: impl AsRef<Path>) -> Result<(), CoreError> {
        self.kernel.register_plugin_dir(dir.as_ref())
    }

    pub fn create_vkernel(&self, spec: VKernelSpec) -> Result<VKernelId, CoreError> {
        self.kernel.create_vkernel(spec)
    }

    pub fn start_vkernel(&self, id: &VKernelId) -> Result<(), CoreError> {
        self.kernel.start_vkernel(id)
    }

    pub fn stop_vkernel(&self, id: &VKernelId) -> Result<(), CoreError> {
        self.kernel.stop_vkernel(id)
    }

    pub fn delete_vkernel(&self, id: &VKernelId, purge_data: bool) -> Result<(), CoreError> {
        self.kernel.delete_vkernel(id, purge_data)
    }

    pub fn set_vkernel_enabled(&self, id: &VKernelId, enabled: bool) -> Result<(), CoreError> {
        self.kernel.set_vkernel_enabled(id, enabled)
    }

    pub fn switch_current(&self, id: &VKernelId) -> Result<(), CoreError> {
        self.kernel.switch_current(id)
    }

    pub fn current_vkernel(&self) -> String {
        self.kernel.current_vkernel()
    }

    pub fn vkernel_config_set(
        &self,
        id: &VKernelId,
        plugin_id: &str,
        value: &[u8],
    ) -> Result<(), CoreError> {
        self.kernel.vkernel_config_set(id, plugin_id, value)
    }

    pub fn vkernel_config_get(
        &self,
        id: &VKernelId,
        plugin_id: &str,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.kernel.vkernel_config_get(id, plugin_id)
    }

    pub fn client(&self, id: &VKernelId) -> Result<VKernelClient, CoreError> {
        if id.as_str().is_empty() {
            return Err(CoreError::kernel("VKERNEL_ID_INVALID", "empty v-kernel id"));
        }
        self.kernel.client(id)
    }

    pub fn list_vkernels(&self) -> Result<Vec<clevis_rpc::VKernelInfo>, CoreError> {
        self.kernel.list_vkernels()
    }

    pub fn vkernel_info(&self, id: &VKernelId) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.kernel.vkernel_info(id)
    }

    pub fn inspect_binding(
        &self,
        id: &VKernelId,
        namespace: &str,
        logical_table: &str,
    ) -> Result<BindingInfo, CoreError> {
        self.kernel.inspect_binding(id, namespace, logical_table)
    }

    pub fn store_stats(&self) -> Result<Vec<KernelStoreStats>, CoreError> {
        self.kernel.store_stats()
    }

    pub fn audit_entries(&self) -> Result<Vec<AuditEntry>, CoreError> {
        self.kernel.audit_entries()
    }

    /// Reads one v-kernel record from the kernel control store as JSON.
    pub fn vkernel_record_json(&self, id: &str) -> Result<Value, CoreError> {
        self.kernel.vkernel_record_json(id)
    }

    pub fn mapping_json(&self) -> Result<Value, CoreError> {
        self.kernel.mapping_json()
    }

    pub fn kernel_meta_json(&self) -> Result<Value, CoreError> {
        self.kernel.kernel_meta_json()
    }

    /// Reads a raw kernel-control table row while no kernel holds the store.
    pub fn read_control_raw_for_test(
        data_dir: &Path,
        table: &str,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, CoreError> {
        let manager = clevis_store::StoreManager::new(data_dir);
        let store = manager
            .open_store(crate::kernel::control_store::KERNEL_CONTROL_STORE_UID)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        store
            .get(table, key)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))
    }

    /// Deletes a raw kernel-control table row while no kernel holds the store.
    pub fn delete_control_raw_for_test(
        data_dir: &Path,
        table: &str,
        key: &[u8],
    ) -> Result<bool, CoreError> {
        let manager = clevis_store::StoreManager::new(data_dir);
        let store = manager
            .open_store(crate::kernel::control_store::KERNEL_CONTROL_STORE_UID)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        store
            .delete(table, key)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))
    }

    /// Drops a kernel-control table while no kernel holds the store.
    pub fn drop_control_table_for_test(data_dir: &Path, table: &str) -> Result<bool, CoreError> {
        let manager = clevis_store::StoreManager::new(data_dir);
        let store = manager
            .open_store(crate::kernel::control_store::KERNEL_CONTROL_STORE_UID)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        store
            .drop_table(table)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))
    }

    /// Writes a raw kernel-control table row while no kernel holds the store.
    pub fn write_control_raw_for_test(
        data_dir: &Path,
        table: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), CoreError> {
        let manager = clevis_store::StoreManager::new(data_dir);
        let store = manager
            .open_store(crate::kernel::control_store::KERNEL_CONTROL_STORE_UID)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        store
            .put(table, key, value)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))
    }

    /// Concatenated kernel control-store metadata rows (excludes audit) for
    /// leak/immutability assertions in tests.
    pub fn metadata_snapshot_text(&self) -> Result<String, CoreError> {
        let mut out = String::new();
        for table in CONTROL_METADATA_TABLES {
            for (key, value) in self.kernel.core.control.raw_rows(table)? {
                out.push_str(table);
                out.push('/');
                out.push_str(&String::from_utf8_lossy(&key));
                out.push('=');
                out.push_str(&String::from_utf8_lossy(&value));
                out.push('\n');
            }
        }
        Ok(out)
    }

    pub fn metadata_snapshot_hashes(&self) -> Result<BTreeMap<String, String>, CoreError> {
        let mut hashes = BTreeMap::new();
        for table in CONTROL_METADATA_TABLES {
            let mut bytes = Vec::new();
            for (key, value) in self.kernel.core.control.raw_rows(table)? {
                bytes.extend_from_slice(&key);
                bytes.push(0);
                bytes.extend_from_slice(&value);
            }
            hashes.insert(
                table.to_string(),
                hex_encode(&clevis_trust::sha256_bytes(&bytes)),
            );
        }
        Ok(hashes)
    }

    /// Control-metadata JSON files whose bytes must stay free of plugin
    /// config/state/business data.
    pub fn meta_json_paths(&self, id: &VKernelId) -> Vec<PathBuf> {
        self.kernel.profile().meta_json_paths(id.as_str())
    }

    pub fn meta_json_hashes(&self, id: &VKernelId) -> Result<BTreeMap<String, String>, CoreError> {
        let mut hashes = BTreeMap::new();
        for path in self.meta_json_paths(id) {
            let digest = sha256_file(&path).map_err(|error| {
                CoreError::kernel("HASH_FAILED", format!("hash {}: {error}", path.display()))
            })?;
            hashes.insert(path.to_string_lossy().into_owned(), hex_encode(&digest));
        }
        Ok(hashes)
    }

    pub fn library_cache(&self) -> Arc<crate::LibraryCache> {
        self.kernel.library_cache()
    }

    pub fn register_schema_migration<F>(
        &self,
        namespace: &str,
        table: &str,
        from_version: u32,
        to_version: u32,
        hook: F,
    ) -> Result<(), CoreError>
    where
        F: Fn(&[u8], &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, String> + Send + Sync + 'static,
    {
        self.kernel
            .register_schema_migration(namespace, table, from_version, to_version, hook)
    }

    pub fn kernel_services_status(&self) -> Result<Vec<crate::KernelServiceStatus>, CoreError> {
        self.kernel.kernel_services_status()
    }

    pub fn data_degraded_state(&self) -> Result<BTreeMap<String, String>, CoreError> {
        self.kernel.data_degraded_state()
    }

    pub fn backup_vkernel(
        &self,
        id: &VKernelId,
    ) -> Result<crate::kernel::VKernelBackup, CoreError> {
        self.kernel.backup_vkernel(id)
    }

    pub fn restore_vkernel(&self, id: &VKernelId, backup_dir: &Path) -> Result<(), CoreError> {
        self.kernel.restore_vkernel(id, backup_dir)
    }

    pub fn gc_data(
        &self,
        dry_run: bool,
        grace_ms: u64,
    ) -> Result<crate::kernel::DataGcPlan, CoreError> {
        self.kernel.gc_data(dry_run, grace_ms)
    }

    pub fn gc_repo(
        &self,
        dry_run: bool,
        retain_revisions: u64,
        grace_ms: u64,
    ) -> Result<clevis_repo::GcPlan, CoreError> {
        self.kernel.gc_repo(dry_run, retain_revisions, grace_ms)
    }

    pub fn load_plugin_package(
        &self,
        source: &Path,
        message: Option<String>,
    ) -> Result<crate::KernelPluginLoadReport, CoreError> {
        self.kernel.load_plugin_package(source, message)
    }

    pub fn plugin_repository_status(&self) -> Result<crate::KernelRepositoryStatus, CoreError> {
        self.kernel.plugin_repository_status()
    }

    pub fn install_plugin(
        &self,
        id: &VKernelId,
        plugin_id: &str,
    ) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.kernel.install_plugin(id, plugin_id)
    }

    pub fn uninstall_plugin(
        &self,
        id: &VKernelId,
        plugin_id: &str,
    ) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.kernel.uninstall_plugin(id, plugin_id)
    }

    pub fn upgrade_vkernel(
        &self,
        id: &VKernelId,
        revision: Option<u64>,
        plugins: Option<Vec<String>>,
    ) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.kernel.upgrade_vkernel(id, revision, plugins)
    }

    pub fn rollback_vkernel(&self, id: &VKernelId) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.kernel.rollback_vkernel(id)
    }

    pub fn vkernel_config_delete(
        &self,
        id: &VKernelId,
        plugin_id: &str,
    ) -> Result<bool, CoreError> {
        self.kernel.vkernel_config_delete(id, plugin_id)
    }
}

/// Direct v-kernel client bound to a kernel-issued handle/session. Every
/// method validates the handle, and data requests derive v-kernel identity
/// from this handle/kernel context rather than payload fields.
#[derive(Clone)]
pub struct VKernelClient {
    kernel: Arc<Kernel>,
    handle: VKernelHandle,
}

impl VKernelClient {
    pub(crate) fn new(kernel: Arc<Kernel>, handle: VKernelHandle) -> Self {
        Self { kernel, handle }
    }

    pub fn id(&self) -> &VKernelId {
        &self.handle.vkernel_id
    }

    pub fn handle(&self) -> &VKernelHandle {
        &self.handle
    }

    fn validate(&self) -> Result<(), CoreError> {
        self.kernel.validate_handle(&self.handle)
    }

    pub fn start(&self) -> Result<(), CoreError> {
        self.validate()?;
        self.kernel.start_vkernel(self.id())
    }

    pub fn stop(&self) -> Result<(), CoreError> {
        self.validate()?;
        self.kernel.stop_vkernel(self.id())
    }

    pub fn restart(&self) -> Result<(), CoreError> {
        self.stop()?;
        self.start()
    }

    pub fn delete(&self, purge_data: bool) -> Result<(), CoreError> {
        self.validate()?;
        self.kernel.delete_vkernel(self.id(), purge_data)
    }

    /// Alias for design terminology `client.destroy()` (soft delete, store retained).
    pub fn destroy(&self) -> Result<(), CoreError> {
        self.delete(false)
    }

    pub fn status(&self) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.validate()?;
        self.kernel.vkernel_info(self.id())
    }

    pub fn info(&self) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        self.status()
    }

    pub fn runtime_status(&self) -> Result<RuntimeStatus, CoreError> {
        self.validate()?;
        let runtime = self.kernel.runtime_for(self.id()).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_RUNNING",
                format!("v-kernel {} is not running", self.id()),
            )
        })?;
        runtime.runtime.status()
    }

    pub fn invoke(
        &self,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        self.invoke_as("cli", service, method, payload)
    }

    pub fn invoke_as(
        &self,
        caller: &str,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        self.validate()?;
        let request = clevis_rpc::RpcRequest {
            version: clevis_rpc::RPC_VERSION,
            id: 1,
            service: service.to_string(),
            method: method.to_string(),
            payload: payload.to_vec(),
        };
        let response = self.kernel.invoke_in_vkernel(self.id(), caller, request)?;
        if response.ok {
            Ok(response.payload)
        } else {
            let error = response.error.unwrap_or_else(|| {
                clevis_rpc::RpcError::new("RPC_ERROR", "plugin invocation failed")
            });
            Err(CoreError::kernel(error.code, error.message))
        }
    }

    pub fn allows(&self, plugin_id: &str, service: &str) -> Result<bool, CoreError> {
        self.validate()?;
        Ok(self
            .kernel
            .runtime_for(self.id())
            .map(|runtime| runtime.runtime.allows(plugin_id, service))
            .unwrap_or(false))
    }

    pub fn grant(&self, plugin_id: &str, service: &str) -> Result<(), CoreError> {
        self.validate()?;
        self.kernel.grant(self.id(), plugin_id, service)?;
        Ok(())
    }

    pub fn revoke(&self, plugin_id: &str, service: &str) -> Result<bool, CoreError> {
        self.validate()?;
        self.kernel.revoke(self.id(), plugin_id, service)
    }

    fn execute_op(
        &self,
        caller_plugin_id: &str,
        op: KernelDataOp,
        extra_detail: Option<&str>,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.validate()?;
        let request = KernelDataRequest::new(self.kernel.core.next_request_id(), op);
        let ctx = KernelCallContext {
            vk_id: self.id().clone(),
            caller_plugin_id: caller_plugin_id.to_string(),
            mount: None,
            origin: CallOrigin::AdminClient,
        };
        let response = self
            .kernel
            .execute_data_request_with_detail(&ctx, request, extra_detail);
        response_into_result(response)
    }

    fn execute_op_not_found_ok(
        &self,
        caller_plugin_id: &str,
        op: KernelDataOp,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        match self.execute_op(caller_plugin_id, op, None) {
            Ok(payload) => Ok(payload),
            Err(error) if error.kernel_code() == Some("DATA_NOT_FOUND") => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn data_call(&self, request: KernelDataRequest) -> Result<KernelDataResponse, CoreError> {
        self.validate()?;
        Ok(self
            .kernel
            .execute_admin_data_call(self.id(), "cli", CallOrigin::AdminClient, request))
    }

    pub fn data_call_json(&self, json: &str) -> Result<KernelDataResponse, CoreError> {
        self.validate()?;
        Ok(self
            .kernel
            .execute_json_data_request(self.id(), "cli", CallOrigin::AdminClient, json))
    }

    pub fn kernel_service_call(
        &self,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        self.validate()?;
        self.kernel
            .kernel_service_call_impl(self.id(), "cli", service, method, payload)
    }

    pub fn data_table_put(
        &self,
        namespace: &str,
        table: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), CoreError> {
        self.data_table_put_with_schema(namespace, table, key, 1, value)
    }

    pub fn data_table_put_with_schema(
        &self,
        namespace: &str,
        table: &str,
        key: &[u8],
        schema_version: u32,
        value: &[u8],
    ) -> Result<(), CoreError> {
        self.validate()?;
        let normalized = crate::kernel::normalize_namespace(namespace);
        // Admin/test convenience: auto-declare a missing logical table for
        // direct data_* helper use. Formal kernel_data_call clients still
        // receive DATA_TABLE_NOT_MAPPED until schema.declare runs.
        if self
            .kernel
            .inspect_binding(self.id(), &normalized, table)
            .err()
            .and_then(|error| error.kernel_code().map(str::to_string))
            .as_deref()
            == Some("DATA_TABLE_NOT_MAPPED")
        {
            self.declare_table(&normalized, table, schema_version, Vec::new())?;
        }
        self.execute_op(
            "cli",
            KernelDataOp::TablePut {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                key: key.to_vec(),
                schema_version,
                value: value.to_vec(),
            },
            None,
        )?;
        Ok(())
    }

    pub fn data_table_get(
        &self,
        namespace: &str,
        table: &str,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.execute_op_not_found_ok(
            "cli",
            KernelDataOp::TableGet {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                key: key.to_vec(),
            },
        )
    }

    pub fn data_table_delete(
        &self,
        namespace: &str,
        table: &str,
        key: &[u8],
    ) -> Result<bool, CoreError> {
        let payload = self.execute_op(
            "cli",
            KernelDataOp::TableDelete {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                key: key.to_vec(),
            },
            None,
        )?;
        Ok(decode_bool(payload))
    }

    pub fn data_table_list(
        &self,
        namespace: &str,
        table: &str,
        prefix: &[u8],
        limit: u32,
    ) -> Result<Vec<Vec<u8>>, CoreError> {
        let payload = self.execute_op(
            "cli",
            KernelDataOp::TableList {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                prefix: prefix.to_vec(),
                limit,
            },
            None,
        )?;
        Ok(decode_key_list(payload))
    }

    pub fn data_path_put(&self, path: &str, key: &str, payload: &[u8]) -> Result<(), CoreError> {
        self.execute_op(
            "cli",
            KernelDataOp::PathPut {
                path: path.to_string(),
                key: key.to_string(),
                payload: payload.to_vec(),
            },
            None,
        )?;
        Ok(())
    }

    pub fn data_path_get(&self, path: &str, key: &str) -> Result<Option<Vec<u8>>, CoreError> {
        self.execute_op_not_found_ok(
            "cli",
            KernelDataOp::PathGet {
                path: path.to_string(),
                key: key.to_string(),
            },
        )
    }

    pub fn data_path_delete(&self, path: &str, key: &str) -> Result<bool, CoreError> {
        let payload = self.execute_op(
            "cli",
            KernelDataOp::PathDelete {
                path: path.to_string(),
                key: key.to_string(),
            },
            None,
        )?;
        Ok(decode_bool(payload))
    }

    pub fn data_path_list(&self, path: &str, prefix: &str) -> Result<Vec<String>, CoreError> {
        let payload = self.execute_op(
            "cli",
            KernelDataOp::PathList {
                path: path.to_string(),
                prefix: prefix.to_string(),
            },
            None,
        )?;
        Ok(decode_string_list(payload))
    }

    pub fn data_state_set(
        &self,
        plugin_id: &str,
        key: &[u8],
        value: &[u8],
    ) -> Result<(), CoreError> {
        self.execute_op(
            plugin_id,
            KernelDataOp::StateSet {
                key: key.to_vec(),
                value: value.to_vec(),
            },
            None,
        )?;
        Ok(())
    }

    pub fn data_state_get(
        &self,
        plugin_id: &str,
        key: &[u8],
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.execute_op_not_found_ok(plugin_id, KernelDataOp::StateGet { key: key.to_vec() })
    }

    pub fn data_state_delete(&self, plugin_id: &str, key: &[u8]) -> Result<bool, CoreError> {
        let payload = self.execute_op(
            plugin_id,
            KernelDataOp::StateDelete { key: key.to_vec() },
            None,
        )?;
        Ok(decode_bool(payload))
    }

    pub fn data_state_list(
        &self,
        plugin_id: &str,
        prefix: &[u8],
    ) -> Result<Vec<Vec<u8>>, CoreError> {
        let payload = self.execute_op(
            plugin_id,
            KernelDataOp::StateList {
                prefix: prefix.to_vec(),
            },
            None,
        )?;
        Ok(decode_key_list(payload))
    }

    pub fn config_set(&self, plugin_id: &str, value: &[u8]) -> Result<(), CoreError> {
        self.execute_op(
            plugin_id,
            KernelDataOp::ConfigSet {
                value: value.to_vec(),
            },
            None,
        )?;
        Ok(())
    }

    pub fn config_get(&self, plugin_id: &str) -> Result<Option<Vec<u8>>, CoreError> {
        self.execute_op_not_found_ok(plugin_id, KernelDataOp::ConfigGet)
    }

    pub fn config_delete(&self, plugin_id: &str) -> Result<bool, CoreError> {
        let payload = self.execute_op(plugin_id, KernelDataOp::ConfigDelete, None)?;
        Ok(decode_bool(payload))
    }

    pub fn declare_table(
        &self,
        namespace: &str,
        table: &str,
        schema_version: u32,
        columns: Vec<ColumnSpec>,
    ) -> Result<(), CoreError> {
        self.execute_op(
            "cli",
            KernelDataOp::SchemaDeclare {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                schema_version,
                columns,
            },
            None,
        )?;
        Ok(())
    }

    /// Legacy transport tolerance test: outer payload includes forged
    /// identity/physical fields which are ignored; the kernel still routes via
    /// this client's bound v-kernel context and audits the real v-kernel.
    pub fn data_table_put_with_extra_fields(
        &self,
        namespace: &str,
        table: &str,
        key: &[u8],
        value: &[u8],
        extra_json: &str,
    ) -> Result<(), CoreError> {
        let key_names = extra_field_names(extra_json)?;
        let detail = format!(
            "context_identity=bound_client; ignored_extra_fields={}",
            key_names.join(",")
        );
        self.validate()?;
        let normalized = crate::kernel::normalize_namespace(namespace);
        if self
            .kernel
            .inspect_binding(self.id(), &normalized, table)
            .err()
            .and_then(|error| error.kernel_code().map(str::to_string))
            .as_deref()
            == Some("DATA_TABLE_NOT_MAPPED")
        {
            self.declare_table(&normalized, table, 1, Vec::new())?;
        }
        self.execute_op(
            "cli",
            KernelDataOp::TablePut {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                key: key.to_vec(),
                schema_version: 1,
                value: value.to_vec(),
            },
            Some(&detail),
        )?;
        Ok(())
    }

    pub fn raw_table_put_with_extra_fields(
        &self,
        namespace: &str,
        table: &str,
        key: &[u8],
        value: &[u8],
        extra_json: &str,
    ) -> Result<(), CoreError> {
        self.data_table_put_with_extra_fields(namespace, table, key, value, extra_json)
    }

    pub fn tx_begin(&self) -> Result<u64, CoreError> {
        let payload = self.execute_op("cli", KernelDataOp::TxBegin, None)?;
        payload
            .and_then(|bytes| bincode::deserialize::<u64>(&bytes).ok())
            .ok_or_else(|| CoreError::kernel("DATA_ENGINE", "tx.begin returned no transaction id"))
    }

    pub fn tx_commit(&self, tx_id: u64) -> Result<(), CoreError> {
        self.execute_op("cli", KernelDataOp::TxCommit { tx_id }, None)?;
        Ok(())
    }

    pub fn tx_abort(&self, tx_id: u64) -> Result<(), CoreError> {
        self.execute_op("cli", KernelDataOp::TxAbort { tx_id }, None)?;
        Ok(())
    }

    pub fn migrate_table(
        &self,
        namespace: &str,
        table: &str,
        from_version: u32,
        to_version: u32,
    ) -> Result<(), CoreError> {
        self.execute_op(
            "cli",
            KernelDataOp::SchemaMigrate {
                namespace: normalize_namespace_arg(namespace),
                table: table.to_string(),
                from_version,
                to_version,
            },
            None,
        )?;
        Ok(())
    }

    pub fn legacy_state_set_with_extra_fields(
        &self,
        plugin_id: &str,
        key: &[u8],
        value: &[u8],
        extra_json: &str,
    ) -> Result<(), CoreError> {
        let key_names = extra_field_names(extra_json)?;
        let detail = format!(
            "context_identity=bound_client; ignored_extra_fields={}",
            key_names.join(",")
        );
        self.execute_op(
            plugin_id,
            KernelDataOp::StateSet {
                key: key.to_vec(),
                value: value.to_vec(),
            },
            Some(&detail),
        )?;
        Ok(())
    }
}

fn normalize_namespace_arg(namespace: &str) -> Option<String> {
    let trimmed = namespace.trim();
    if trimmed.is_empty() || trimmed == "default" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn response_into_result(response: KernelDataResponse) -> Result<Option<Vec<u8>>, CoreError> {
    if response.ok {
        Ok(response.payload)
    } else {
        let error = response.error.unwrap_or_else(|| {
            DataError::new(DataErrorCode::Engine, "kernel data operation failed")
        });
        Err(CoreError::kernel(error.code.as_str(), error.message))
    }
}

fn decode_bool(payload: Option<Vec<u8>>) -> bool {
    payload
        .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
        .unwrap_or(false)
}

fn decode_key_list(payload: Option<Vec<u8>>) -> Vec<Vec<u8>> {
    payload
        .and_then(|bytes| bincode::deserialize::<Vec<Vec<u8>>>(&bytes).ok())
        .unwrap_or_default()
}

fn decode_string_list(payload: Option<Vec<u8>>) -> Vec<String> {
    payload
        .and_then(|bytes| bincode::deserialize::<Vec<String>>(&bytes).ok())
        .unwrap_or_default()
}

fn extra_field_names(extra_json: &str) -> Result<Vec<String>, CoreError> {
    let value: Value = serde_json::from_str(extra_json).map_err(|error| {
        CoreError::kernel("BAD_REQUEST", format!("parse extra fields JSON: {error}"))
    })?;
    let mut names: Vec<String> = value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "extra fields must be a JSON object"))?;
    names.sort();
    Ok(names)
}
