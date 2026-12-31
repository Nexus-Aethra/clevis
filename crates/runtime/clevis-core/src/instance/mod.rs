//! Unified instance orchestration layer shared by kernel services and
//! v-kernel instances.
//!
//! The low-level lifecycle primitives live in [`crate::runtime::Runtime`]
//! (`load_plugin`, `reload_plugin`, `unload_plugin`, `rollback_plugin`).
//! `InstanceController` is the single orchestration entry point above them:
//! it owns the common pipeline
//!
//! `select entries -> validate -> mutate runtime -> recompute mounts/permissions
//! -> persist control record -> audit/rollback`
//!
//! for both scopes:
//! - v-kernel instances (`install_plugin` / `uninstall_plugin` / pin rebind /
//!   start / stop): hot add/remove/replace through the Runtime primitives when
//!   the record change is an incremental plugin-set change, with a full
//!   stop/rebuild fallback when the change requires re-assembly.
//! - kernel-public service instances (`initialize_kernel_services`): the same
//!   trust gate, runtime construction, plugin load and audit stages.

mod kernel_service;
mod vkernel;

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clevis_manifest::{is_path_within, normalize_path};
use clevis_rpc::{interface_catalog, PermissionStore};
use clevis_trust::verify_library;

use crate::kernel::catalog::CatalogEntry;
use crate::kernel::{Kernel, KernelCore};
use crate::runtime::Runtime;
use crate::{CoreError, PluginSpec};

/// Orchestrates one instance scope (kernel services or a v-kernel) through the
/// shared lifecycle pipeline. Callers must hold the kernel `lifecycle_lock`
/// when the operation mutates instance state.
pub(crate) struct InstanceController<'a> {
    pub(super) kernel: &'a Kernel,
}

impl<'a> InstanceController<'a> {
    pub(crate) fn new(kernel: &'a Kernel) -> Self {
        Self { kernel }
    }

    pub(super) fn core(&self) -> &Arc<KernelCore> {
        &self.kernel.core
    }

    /// Shared runtime shell (policy, retire/drain timeouts and the process-wide
    /// library cache). Scope-specific wiring (state store or kernel-public
    /// host) is added by the caller.
    pub(super) fn runtime_shell(&self) -> Runtime {
        let core = &self.kernel.core;
        Runtime::with_policy(
            PermissionStore::default(),
            Duration::from_millis(core.profile.retire_delay_ms),
            Duration::from_millis(core.profile.drain_timeout_ms),
        )
        .with_library_cache(core.library_cache.clone())
    }

    /// Shared trust gate: verify the artifact signature/hash for an entry
    /// before any runtime loads it.
    pub(super) fn verify_entry_library(
        &self,
        entry: &CatalogEntry,
        plugin_id: &str,
    ) -> Result<PathBuf, CoreError> {
        let library = entry.library_path()?.to_path_buf();
        let system = entry.trust_class == "system";
        verify_library(
            &library,
            &entry.manifest,
            &self.kernel.core.trust_store,
            self.kernel.core.trust_policy,
            system,
        )
        .map_err(|error| {
            CoreError::kernel(
                "TRUST_DENIED",
                format!("trust check plugin {plugin_id}: {error}"),
            )
        })?;
        Ok(library)
    }

    /// Shared load stage: trust-gate the entry and load it into an already
    /// constructed runtime. Used by both v-kernel and kernel-service scopes.
    pub(super) fn load_entry_into_runtime(
        &self,
        runtime: &Arc<Runtime>,
        entry: &CatalogEntry,
        spec: PluginSpec,
        config: &[u8],
        label: &str,
    ) -> Result<(), CoreError> {
        let library = self.verify_entry_library(entry, label)?;
        runtime.load_plugin(&library, spec, config)?;
        Ok(())
    }
}

pub(super) fn lock_error<T>(_: T) -> CoreError {
    CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned")
}

/// Validates a plugin's kernel-service requirements against the selected and
/// enabled kernel service sets and the available service versions.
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

/// Builds the runtime plugin spec for a v-kernel selected plugin entry.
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

/// Stable topological order of selected plugins based on manifest imports and
/// provided paths (moved from vkernel lifecycle so both scopes share it).
pub(crate) fn order_plugins(
    entries: &BTreeMap<String, CatalogEntry>,
    selected: &[String],
) -> Vec<String> {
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
