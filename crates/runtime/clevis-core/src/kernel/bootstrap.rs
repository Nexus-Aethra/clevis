//! Kernel-global bootstrap/loader for installing repository plugins into any
//! v-kernel instance.
//!
//! The repository (`kernel.plugin_load`) and this loader are both kernel-level
//! capabilities: an artifact is verified and pinned from the global repository
//! or catalog, then attached to the target instance record. Running instances go
//! through the shared `InstanceController` hot reconcile path (Runtime
//! load/reload/unload) for incremental plugin-set changes, with a full
//! stop/rebuild fallback and record rollback on failure. Stopped instances are
//! statically validated (resolve/trust/ABI inspect) before the record is
//! persisted so a bad artifact cannot leave behind an unloadable selection.

use std::collections::{BTreeMap, HashSet};

use clevis_bridge_protocol::BRIDGE_PLUGIN_ID;
use clevis_kernel_api::VKernelId;
use clevis_manifest::{normalize_path, Layer};
use clevis_rpc::{
    VKernelInfo, VKernelPluginNode, VKernelPluginTreeResponse, KERNEL_CONTROL_FORMAT_VERSION,
};

use super::meta::{VKernelRecord, VKERNEL_RECORD_FORMAT_VERSION};
use super::{normalize_plugins, Kernel};
use crate::instance::{validate_requirements, InstanceController};
use crate::vkernel::virtual_plugins::{
    is_virtual_plugin_id, plan_virtual_plugins, BACKING_ARTIFACT, ORIGIN_SELECTED,
};
use crate::CoreError;

fn lock_error<T>(_: T) -> CoreError {
    CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned")
}

impl Kernel {
    /// Install (pin + load) a plugin from the kernel-global repository/catalog
    /// into any v-kernel instance.
    ///
    /// Re-installing the same plugin at the same artifact pin is idempotent;
    /// installing a newer repository revision updates the pin. Running
    /// instances hot-reconcile the single added/removed/replaced plugin through
    /// the shared `InstanceController` (Runtime load/reload/unload + mounts and
    /// permissions recompute), falling back to stop/rebuild when the change
    /// needs re-assembly; failures roll back the runtime and record. Stopped
    /// instances are statically validated (resolve/trust/ABI inspect) before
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
        let (entry, repo_revision) =
            InstanceController::new(self).resolve_install_entry(plugin_id)?;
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
        InstanceController::new(self).apply_vkernel_record_change(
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
            let (entry, rev) = match InstanceController::new(self).resolve_install_entry(plugin_id)
            {
                Ok(resolved) => resolved,
                // Bundled plugins installed from the plugin directory (for
                // example the UI plugins) are not necessarily present in an
                // initialized global repository. Only a plugin that is
                // genuinely absent from the repository falls back to the
                // catalog; repository integrity errors must propagate.
                Err(error) if error.kernel_code() == Some("PLUGIN_NOT_FOUND") => {
                    match self.core.catalog_entry(plugin_id) {
                        Some(entry) => (entry, None),
                        None => {
                            // Never silently drop a selected plugin when its
                            // entry cannot be resolved here: keep the
                            // selection and its recorded pin so the next start
                            // can validate it and report the real problem.
                            if let Some(pin) = record.pins.get(plugin_id) {
                                plugins.push(plugin_id.clone());
                                pins.insert(plugin_id.clone(), pin.clone());
                            }
                            continue;
                        }
                    }
                }
                Err(error) => return Err(error),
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
        if !validate_loadable
            && updated.plugins == record.plugins
            && updated.pins == record.pins
            && updated.repo_revision == record.repo_revision
        {
            // Nothing was refreshed: do not rewrite the record, clear its
            // upgrade rollback snapshot or log a misleading successful rebind.
            return self.vkernel_info(vk_id);
        }
        InstanceController::new(self).apply_vkernel_record_change(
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
        InstanceController::new(self).apply_vkernel_record_change(
            vk_id,
            record,
            updated,
            "vkernel.plugin_uninstall",
            plugin_id,
            true,
        )?;
        self.vkernel_info(vk_id)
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
