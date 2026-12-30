//! Kernel-global bootstrap/loader for installing repository plugins into any
//! v-kernel instance.
//!
//! The repository (`kernel.plugin_load`) and this loader are both kernel-level
//! capabilities: an artifact is verified and pinned from the global repository
//! or catalog, then attached to the target instance record. If the instance is
//! running, the kernel restarts its runtime with the updated plugin set and
//! rolls back the record if the new runtime fails to start. If the instance is
//! stopped, the updated record is preflight-loaded before it is persisted so a
//! bad artifact cannot leave behind an unloadable selection.

use std::collections::{BTreeMap, HashSet};

use clevis_bridge_protocol::BRIDGE_PLUGIN_ID;
use clevis_kernel_api::VKernelId;
use clevis_manifest::{normalize_path, Layer, Manifest};
use clevis_repo::{Repo, RepoError};
use clevis_rpc::{
    VKernelInfo, VKernelPluginNode, VKernelPluginTreeResponse, KERNEL_CONTROL_FORMAT_VERSION,
};

use super::catalog::CatalogEntry;
use super::meta::{write_json_file, VKernelRecord, VKERNEL_RECORD_FORMAT_VERSION};
use super::{normalize_plugins, Kernel, VKernelLiveState};
use crate::vkernel::lifecycle::validate_requirements;
use crate::vkernel::virtual_plugins::{
    is_virtual_plugin_id, plan_virtual_plugins, BACKING_ARTIFACT, ORIGIN_SELECTED,
};
use crate::CoreError;

fn lock_error<T>(_: T) -> CoreError {
    CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned")
}

impl Kernel {
    /// Resolve the newest installable artifact for `plugin_id`. An initialized
    /// global repository is authoritative; direct catalog/plugin-dir entries
    /// are only a fallback for profiles whose repository is not initialized.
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
    /// runtime fails to start. Stopped instances are preflight-loaded before
    /// their record is persisted.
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
        if plugin_id == BRIDGE_PLUGIN_ID {
            return Err(CoreError::kernel(
                "PLUGIN_BOOTSTRAPPED",
                "plugin-bridge is kernel-bootstrapped for every v-kernel and cannot be installed",
            ));
        }
        if is_virtual_plugin_id(&self.core, plugin_id) {
            return Err(CoreError::kernel(
                "PLUGIN_VIRTUAL_PROTECTED",
                format!(
                    "plugin {plugin_id} is provisioned automatically by the v-kernel and cannot be installed manually"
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
            // Same pin is idempotent; keep the record's existing repo_revision
            // because the pinned artifact provenance did not change.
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
            repo_revision,
            // Installing a plugin changes the plugin set, so any upgrade
            // rollback snapshot from an older generation is no longer valid.
            rollback: None,
        };
        self.apply_instance_record_change(
            vk_id,
            record,
            updated,
            "vkernel.plugin_install",
            plugin_id,
            true,
        )?;
        self.vkernel_info(vk_id)
    }

    /// Rebind all installed plugins of a stopped v-kernel to their current
    /// install/catalog pins in a single record update. Unlike calling
    /// `install_plugin` in a loop, every pin is refreshed together before the
    /// preflight `validate_record_loadable` checks all of them, so upgrades
    /// that change several plugin binaries at once do not fail halfway.
    pub fn rebind_catalog_pins(&self, vk_id: &VKernelId) -> Result<VKernelInfo, CoreError> {
        self.rebind_catalog_pins_inner(vk_id, true)
    }

    /// Upgrade-path variant of [`Self::rebind_catalog_pins`] that refreshes
    /// pins without loading plugin code in a throwaway preflight runtime.
    /// Embedded UI plugins open real windows (and GPUI graphics resources) on
    /// load, which makes an immediate teardown unsafe on Windows; the next
    /// `start_vkernel` still performs full trust/load validation.
    pub fn rebind_catalog_pins_for_upgrade(
        &self,
        vk_id: &VKernelId,
    ) -> Result<VKernelInfo, CoreError> {
        self.rebind_catalog_pins_inner(vk_id, false)
    }

    fn rebind_catalog_pins_inner(
        &self,
        vk_id: &VKernelId,
        validate_loadable: bool,
    ) -> Result<VKernelInfo, CoreError> {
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
                format!("v-kernel {vk_id} is running; stop it before rebinding pins"),
            ));
        }
        let meta = self.core.meta.lock().map_err(lock_error)?.clone();
        let available = self.core.available_kernel_service_versions();
        let mut plugins = Vec::new();
        let mut pins = BTreeMap::new();
        let mut repo_revision = record.repo_revision;
        for plugin_id in &record.plugins {
            let Ok((entry, rev)) = self.resolve_install_entry(plugin_id) else {
                continue;
            };
            if entry.layer != Layer::VKernel {
                continue;
            }
            validate_requirements(
                &entry,
                &record.kernel_services,
                &meta.kernel_services,
                &available,
            )?;
            if rev.is_some() {
                repo_revision = rev;
            }
            plugins.push(plugin_id.clone());
            pins.insert(plugin_id.clone(), entry.pin()?);
        }
        let updated = VKernelRecord {
            format_version: VKERNEL_RECORD_FORMAT_VERSION,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: record.kernel_base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins: normalize_plugins(&plugins)?,
            pins,
            store_binding: record.store_binding.clone(),
            repo_revision,
            rollback: None,
        };
        self.apply_instance_record_change(
            vk_id,
            record,
            updated,
            "vkernel.pin_rebind",
            vk_id.as_str(),
            validate_loadable,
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
        if plugin_id == BRIDGE_PLUGIN_ID {
            return Err(CoreError::kernel(
                "PLUGIN_BOOTSTRAPPED",
                "plugin-bridge is kernel-bootstrapped for every v-kernel and cannot be uninstalled",
            ));
        }
        if is_virtual_plugin_id(&self.core, plugin_id) {
            return Err(CoreError::kernel(
                "PLUGIN_VIRTUAL_PROTECTED",
                format!(
                    "plugin {plugin_id} is provisioned automatically by the v-kernel and cannot be uninstalled manually"
                ),
            ));
        }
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
        let repo_revision = if plugins.is_empty() {
            None
        } else {
            record.repo_revision
        };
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
            repo_revision,
            // Uninstalling also changes the plugin set and invalidates any
            // old upgrade rollback snapshot.
            rollback: None,
        };
        self.apply_instance_record_change(
            vk_id,
            record,
            updated,
            "vkernel.plugin_uninstall",
            plugin_id,
            true,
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
        validate_stopped: bool,
    ) -> Result<(), CoreError> {
        let was_running = self.runtime_for(vk_id).is_some();
        if was_running {
            self.stop_vkernel_locked(vk_id)?;
        } else if validate_stopped {
            // Stopped instances have no runtime to restart, so validate the
            // whole updated selection (including previously installed plugins)
            // before persisting it. A pre-existing bad plugin must be removed
            // before unrelated installs can pass this fail-closed preflight.
            self.validate_record_loadable(&updated_record)?;
        }
        if let Err(error) = write_json_file(
            &self.core.profile.vkernel_file(vk_id.as_str()),
            &updated_record,
            "KERNEL_META_WRITE_FAILED",
        ) {
            if was_running {
                if let Err(restart) = self.start_vkernel_locked(vk_id) {
                    let detail = format!(
                        "{operation} failed to write record: {error}; restart previous runtime failed: {restart}"
                    );
                    let _ = self.core.audit_event(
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
                let _ = self.core.audit_event(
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
                let _ = self.core.audit_event(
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
        self.core
            .vkernels
            .lock()
            .map_err(lock_error)?
            .insert(vk_id.as_str().to_string(), updated_record.clone());
        if was_running {
            if let Err(error) = self.start_vkernel_locked(vk_id) {
                let mut problems = Vec::new();
                match write_json_file(
                    &self.core.profile.vkernel_file(vk_id.as_str()),
                    &old_record,
                    "KERNEL_META_WRITE_FAILED",
                ) {
                    Ok(()) => {
                        match self.core.vkernels.lock() {
                            Ok(mut records) => {
                                records.insert(vk_id.as_str().to_string(), old_record.clone());
                            }
                            Err(_) => problems.push(
                                "restore in-memory v-kernel record: lock poisoned".to_string(),
                            ),
                        }
                        if problems.is_empty() {
                            if let Err(restart) = self.start_vkernel_locked(vk_id) {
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
                        problems.push(format!("restore record file: {restore_error}"));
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
                let _ = self.core.audit_event(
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
            self.set_live_state(vk_id.as_str(), VKernelLiveState::Stopped);
        }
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
        Ok(())
    }

    /// Returns the plugin tree of one v-kernel instance for the kernel control
    /// plane / UI. Running instances report the plugins actually loaded by
    /// their runtime (including kernel-bootstrapped plugins such as
    /// plugin-bridge); stopped instances report the selected record plugins and
    /// their pinned identities with mounts resolved from their pinned artifact
    /// (falling back to the catalog only for unpinned entries). This is a
    /// best-effort snapshot without `lifecycle_lock`; a UI poll may observe a
    /// mid-transition instance, which the next poll refreshes.
    pub fn plugin_tree(&self, vk_id: &VKernelId) -> Result<VKernelPluginTreeResponse, CoreError> {
        let info = self.vkernel_info(vk_id)?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        let runtime = self.runtime_for(vk_id);
        let mut plugins = Vec::new();
        if let Some(runtime) = runtime {
            for plugin_id in &runtime.plugins {
                if let Some(virtual_meta) = runtime
                    .virtual_plugins
                    .iter()
                    .find(|item| &item.id == plugin_id)
                {
                    let pinned = record.pins.contains_key(plugin_id);
                    let mount = if virtual_meta.mount.is_empty() {
                        runtime.mounts.get(plugin_id).cloned().unwrap_or_default()
                    } else {
                        virtual_meta.mount.clone()
                    };
                    plugins.push(VKernelPluginNode {
                        id: plugin_id.clone(),
                        mount,
                        layer: virtual_meta.layer.clone(),
                        trust_class: virtual_meta.trust_class.clone(),
                        state: "loaded".into(),
                        pinned,
                        origin: virtual_meta.origin.clone(),
                        backing: virtual_meta.backing.clone(),
                    });
                    continue;
                }
                let (layer, trust_class, pinned) = match record.pins.get(plugin_id) {
                    Some(pin) => (pin.layer.clone(), pin.trust_class.clone(), true),
                    None => {
                        let entry = self.core.catalog_entry(plugin_id);
                        let layer = entry
                            .as_ref()
                            .map(|entry| entry.layer.as_str().to_string())
                            .unwrap_or_else(|| Layer::VKernel.as_str().to_string());
                        let trust_class = entry
                            .as_ref()
                            .map(|entry| entry.trust_class.clone())
                            .unwrap_or_else(|| "unknown".to_string());
                        (layer, trust_class, false)
                    }
                };
                plugins.push(VKernelPluginNode {
                    id: plugin_id.clone(),
                    mount: runtime.mounts.get(plugin_id).cloned().unwrap_or_default(),
                    layer,
                    trust_class,
                    state: "loaded".into(),
                    pinned,
                    origin: ORIGIN_SELECTED.into(),
                    backing: BACKING_ARTIFACT.into(),
                });
            }
        } else {
            let plan = plan_virtual_plugins(&self.core, &record)?;
            let mut seen: HashSet<String> = HashSet::new();
            for meta in plan.all_metas() {
                let pinned = record.pins.contains_key(&meta.id);
                let mount = if !meta.mount.is_empty() {
                    meta.mount.clone()
                } else if let Some(pin) = record.pins.get(&meta.id) {
                    self.core
                        .resolve_pinned_mount_for_display(&meta.id, pin)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                seen.insert(meta.id.clone());
                plugins.push(VKernelPluginNode {
                    id: meta.id,
                    mount,
                    layer: meta.layer,
                    trust_class: meta.trust_class,
                    state: "selected".into(),
                    pinned,
                    origin: meta.origin,
                    backing: meta.backing,
                });
            }
            for plugin_id in &record.plugins {
                if seen.contains(plugin_id) {
                    continue;
                }
                let (layer, trust_class, pinned, mount) = match record.pins.get(plugin_id) {
                    Some(pin) => {
                        // Display-only lookup avoids re-hashing pinned packages
                        // on every UI poll; runtime start still verifies hashes.
                        let mount = self
                            .core
                            .resolve_pinned_mount_for_display(plugin_id, pin)
                            .unwrap_or_default();
                        (pin.layer.clone(), pin.trust_class.clone(), true, mount)
                    }
                    None => {
                        let entry = self.core.catalog_entry(plugin_id);
                        let layer = entry
                            .as_ref()
                            .map(|entry| entry.layer.as_str().to_string())
                            .unwrap_or_else(|| Layer::VKernel.as_str().to_string());
                        let trust_class = entry
                            .as_ref()
                            .map(|entry| entry.trust_class.clone())
                            .unwrap_or_else(|| "unknown".to_string());
                        let mount = entry
                            .and_then(|entry| entry.manifest.plugin.mount.clone())
                            .and_then(|mount| normalize_path(&mount))
                            .unwrap_or_default();
                        (layer, trust_class, false, mount)
                    }
                };
                plugins.push(VKernelPluginNode {
                    id: plugin_id.clone(),
                    mount,
                    layer,
                    trust_class,
                    state: "selected".into(),
                    pinned,
                    origin: ORIGIN_SELECTED.into(),
                    backing: BACKING_ARTIFACT.into(),
                });
            }
        }
        plugins.sort_by(|left, right| {
            left.mount
                .cmp(&right.mount)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(VKernelPluginTreeResponse {
            format_version: KERNEL_CONTROL_FORMAT_VERSION,
            id: info.id,
            display_name: info.display_name,
            enabled: info.enabled,
            running: info.running,
            phase: info.phase,
            plugins,
        })
    }
}
