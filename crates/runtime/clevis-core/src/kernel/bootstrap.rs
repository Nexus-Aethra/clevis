//! Kernel-global bootstrap/loader for installing repository plugins into any
//! v-kernel instance.
//!
//! The repository (`kernel.plugin_load`) and this loader are both kernel-level
//! capabilities: an artifact is verified and pinned from the global repository
//! or catalog, then attached to the target instance record. If the instance is
//! running, the kernel restarts its runtime with the updated plugin set and
//! rolls back the record if the new runtime fails to start.

use clevis_kernel_api::VKernelId;
use clevis_manifest::{Layer, Manifest};
use clevis_repo::{Repo, RepoError};
use clevis_rpc::VKernelInfo;

use super::catalog::CatalogEntry;
use super::meta::{write_json_file, VKernelRecord, VKERNEL_RECORD_FORMAT_VERSION};
use super::{normalize_plugins, Kernel};
use crate::vkernel::lifecycle::validate_requirements;
use crate::CoreError;

fn lock_error<T>(_: T) -> CoreError {
    CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned")
}

impl Kernel {
    /// Resolve the newest installable artifact for `plugin_id`: the global
    /// repository head takes precedence; direct catalog/plugin-dir entries are
    /// used as a fallback for kernel/test setups without a repository.
    fn resolve_install_entry(
        &self,
        plugin_id: &str,
    ) -> Result<(CatalogEntry, Option<u64>), CoreError> {
        match Repo::open_data_dir(&self.core.profile.data_dir) {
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
            }
            Err(RepoError::NotInitialized { .. }) => {}
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        }
        if let Some(entry) = self.core.catalog_entry(plugin_id) {
            return Ok((entry, None));
        }
        Err(CoreError::kernel(
            "PLUGIN_NOT_FOUND",
            format!("plugin {plugin_id} is not present in the kernel catalog or repository"),
        ))
    }

    /// Install (pin + load) a plugin from the kernel-global repository/catalog
    /// into any v-kernel instance.
    ///
    /// Re-installing the same plugin at the same artifact pin is idempotent;
    /// installing a newer repository revision updates the pin. Running
    /// instances are restarted with the new runtime and rolled back if the new
    /// runtime fails to start.
    pub fn install_plugin(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
    ) -> Result<VKernelInfo, CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let (entry, repo_revision) = self.resolve_install_entry(plugin_id)?;
        if entry.layer != Layer::VKernel {
            return Err(CoreError::kernel(
                "LAYER_MISMATCH",
                format!(
                    "plugin {plugin_id} declares layer {} and cannot be installed as a v-kernel plugin",
                    entry.layer
                ),
            ));
        }
        let meta = self.core.meta.lock().map_err(lock_error)?.clone();
        let available = self.core.available_kernel_service_versions();
        validate_requirements(
            &entry,
            &record.kernel_services,
            &meta.kernel_services,
            &available,
        )?;
        let pin = entry.pin()?;
        if record.plugins.iter().any(|id| id == plugin_id)
            && record.pins.get(plugin_id) == Some(&pin)
        {
            return self.vkernel_info(vk_id);
        }
        let mut plugins = record.plugins.clone();
        if !plugins.iter().any(|id| id == plugin_id) {
            plugins.push(plugin_id.to_string());
        }
        let plugins = normalize_plugins(&plugins)?;
        let mut pins = record.pins.clone();
        pins.insert(plugin_id.to_string(), pin);
        let updated = VKernelRecord {
            format_version: VKERNEL_RECORD_FORMAT_VERSION,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: record.kernel_base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins,
            pins,
            store_binding: record.store_binding.clone(),
            repo_revision: repo_revision.or(record.repo_revision),
            rollback: record.rollback.clone(),
        };
        self.apply_instance_record_change(
            vk_id,
            record,
            updated,
            "vkernel.plugin_install",
            plugin_id,
        )?;
        self.vkernel_info(vk_id)
    }

    /// Uninstall a plugin from one v-kernel instance (remove selection + pin).
    pub fn uninstall_plugin(
        &self,
        vk_id: &VKernelId,
        plugin_id: &str,
    ) -> Result<VKernelInfo, CoreError> {
        let _lifecycle = self.lifecycle_lock.lock().map_err(lock_error)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if !record.plugins.iter().any(|id| id == plugin_id) {
            return Err(CoreError::kernel(
                "PLUGIN_NOT_INSTALLED",
                format!("plugin {plugin_id} is not installed in v-kernel {vk_id}"),
            ));
        }
        let plugins = normalize_plugins(
            &record
                .plugins
                .iter()
                .filter(|id| id.as_str() != plugin_id)
                .cloned()
                .collect::<Vec<_>>(),
        )?;
        let mut pins = record.pins.clone();
        pins.remove(plugin_id);
        let updated = VKernelRecord {
            format_version: VKERNEL_RECORD_FORMAT_VERSION,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: record.kernel_base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins,
            pins,
            store_binding: record.store_binding.clone(),
            repo_revision: record.repo_revision,
            rollback: record.rollback.clone(),
        };
        self.apply_instance_record_change(
            vk_id,
            record,
            updated,
            "vkernel.plugin_uninstall",
            plugin_id,
        )?;
        self.vkernel_info(vk_id)
    }

    fn apply_instance_record_change(
        &self,
        vk_id: &VKernelId,
        old_record: VKernelRecord,
        updated_record: VKernelRecord,
        operation: &str,
        plugin_id: &str,
    ) -> Result<(), CoreError> {
        let was_running = self.runtime_for(vk_id).is_some();
        if was_running {
            self.stop_vkernel_locked(vk_id)?;
        }
        if let Err(error) = write_json_file(
            &self.core.profile.vkernel_file(vk_id.as_str()),
            &updated_record,
            "KERNEL_META_WRITE_FAILED",
        ) {
            if was_running {
                let _ = self.start_vkernel_locked(vk_id);
            }
            return Err(error);
        }
        self.core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            operation,
            plugin_id,
            None,
            None,
            "ok",
            &format!("plugins={}", updated_record.plugins.join(",")),
        );
        if was_running {
            if let Err(error) = self.start_vkernel_locked(vk_id) {
                let _ = write_json_file(
                    &self.core.profile.vkernel_file(vk_id.as_str()),
                    &old_record,
                    "KERNEL_META_WRITE_FAILED",
                );
                if let Ok(mut records) = self.core.vkernels.lock() {
                    records.insert(vk_id.as_str().to_string(), old_record);
                }
                let _ = self.start_vkernel_locked(vk_id);
                return Err(error);
            }
        }
        Ok(())
    }
}
