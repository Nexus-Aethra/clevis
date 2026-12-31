//! Kernel-public service instance scope for [`super::InstanceController`].
//!
//! Kernel services share the same trust gate, runtime shell, plugin load stage
//! and audit pipeline as v-kernel instances; their metadata (service pins) is
//! persisted into the kernel meta control row.

use std::collections::BTreeMap;
use std::sync::Arc;

use clevis_manifest::{Layer, Manifest};
use clevis_rpc::{interface_catalog, PermissionStore};

use super::super::kernel::catalog::CatalogEntry;
use super::super::kernel::meta::KernelServicePin;
use super::super::kernel::services::{
    pin_for_entry, service_interface, service_methods, KernelServiceStatus, LoadedService,
};
use super::super::runtime::Runtime;
use super::super::{CoreError, PluginSpec};
use super::{lock_error, InstanceController};

impl<'a> InstanceController<'a> {
    /// Loads every enabled kernel-public service through the unified pipeline:
    /// select entry -> validate layer/trust/mount/interface -> resolve pin ->
    /// build runtime -> trust-gate + load plugin -> persist pins -> audit.
    pub(crate) fn initialize_kernel_services(&self) -> Result<(), CoreError> {
        let core = self.core().clone();
        let meta = core.meta.lock().map_err(lock_error)?.clone();
        let mut new_pins: BTreeMap<String, KernelServicePin> = meta.service_pins.clone();
        let mut pins_changed = false;
        let mut states: BTreeMap<String, KernelServiceStatus> = BTreeMap::new();
        let mut loaded_services: BTreeMap<String, LoadedService> = BTreeMap::new();
        let mut keepalive: Vec<Arc<Runtime>> = Vec::new();

        for service_id in &meta.kernel_services {
            let mut status = KernelServiceStatus {
                id: service_id.clone(),
                enabled: true,
                available: false,
                phase: "unavailable".into(),
                version: None,
                layer: None,
                interface_hash: None,
                api_version: None,
                error: None,
            };
            let entry = match core.catalog_entry(service_id) {
                Some(entry) => entry,
                None => {
                    status.error = Some("not present in the kernel plugin catalog".into());
                    let _ = core.audit_event(
                        "kernel",
                        "kernel",
                        "kernel.service.load",
                        service_id,
                        None,
                        None,
                        "KERNEL_SERVICE_UNAVAILABLE",
                        "not present in the kernel plugin catalog",
                    );
                    states.insert(service_id.clone(), status);
                    continue;
                }
            };
            status.version = Some(entry.manifest.plugin.version.clone());
            status.layer = Some(entry.layer.as_str().to_string());
            status.interface_hash = Some(format!("{:016x}", entry.manifest.interface_hash()));
            if entry.layer != Layer::KernelPublic {
                status.phase = "failed".into();
                status.error = Some(format!(
                    "manifest layer {} is not kernel-public",
                    entry.layer
                ));
                let _ = core.audit_event(
                    "kernel",
                    "kernel",
                    "kernel.service.load",
                    service_id,
                    entry.artifact_sha256.as_deref(),
                    None,
                    "LAYER_MISMATCH",
                    status.error.as_deref().unwrap_or(""),
                );
                states.insert(service_id.clone(), status);
                continue;
            }
            if entry.trust_class != "system" {
                status.phase = "failed".into();
                status.error = Some("kernel-public service requires system trust".into());
                let _ = core.audit_event(
                    "kernel",
                    "kernel",
                    "kernel.service.load",
                    service_id,
                    entry.artifact_sha256.as_deref(),
                    None,
                    "TRUST_DENIED",
                    status.error.as_deref().unwrap_or(""),
                );
                states.insert(service_id.clone(), status);
                continue;
            }
            if entry.manifest.plugin.mount.is_some() {
                status.phase = "failed".into();
                status.error =
                    Some("kernel-public service must not declare a v-kernel mount".into());
                let _ = core.audit_event(
                    "kernel",
                    "kernel",
                    "kernel.service.load",
                    service_id,
                    entry.artifact_sha256.as_deref(),
                    None,
                    "LAYER_MISMATCH",
                    status.error.as_deref().unwrap_or(""),
                );
                states.insert(service_id.clone(), status);
                continue;
            }
            let Some((interface_path, api_version)) =
                service_interface(service_id, &entry.manifest)
            else {
                status.phase = "failed".into();
                status.error = Some(format!(
                    "kernel-public service must provide /system/{service_id}/service or /system/{service_id}"
                ));
                let _ = core.audit_event(
                    "kernel",
                    "kernel",
                    "kernel.service.load",
                    service_id,
                    entry.artifact_sha256.as_deref(),
                    None,
                    "KERNEL_SERVICE_INVALID",
                    status.error.as_deref().unwrap_or(""),
                );
                states.insert(service_id.clone(), status);
                continue;
            };
            status.api_version = Some(api_version);
            let pin = match pin_for_entry(&entry, api_version) {
                Ok(pin) => pin,
                Err(error) => {
                    status.phase = "failed".into();
                    status.error = Some(error.to_string());
                    states.insert(service_id.clone(), status);
                    continue;
                }
            };
            if let Some(existing) = meta.service_pins.get(service_id) {
                if existing != &pin && core.allow_service_pin_rebind {
                    // Explicit host upgrade path: follow the current catalog
                    // artifact for kernel-public services and persist below.
                    new_pins.insert(service_id.clone(), pin.clone());
                    pins_changed = true;
                } else if existing != &pin {
                    status.phase = "failed".into();
                    status.error = Some(format!(
                        "PIN_MISMATCH: kernel service {service_id} artifact does not match kernel meta pin"
                    ));
                    let _ = core.audit_event(
                        "kernel",
                        "kernel",
                        "kernel.service.load",
                        service_id,
                        Some(&pin.artifact_sha256),
                        None,
                        "PIN_MISMATCH",
                        "kernel-public service artifact changed; explicit kernel base upgrade required",
                    );
                    states.insert(service_id.clone(), status);
                    continue;
                }
            } else {
                new_pins.insert(service_id.clone(), pin.clone());
                pins_changed = true;
            }
            let load_result = (|| -> Result<Arc<Runtime>, CoreError> {
                let runtime = Arc::new(self.runtime_shell().with_kernel_public(core.clone()));
                let spec = build_kernel_service_spec(&entry.manifest, &entry);
                self.load_entry_into_runtime(&runtime, &entry, spec, b"{}", service_id)?;
                Ok(runtime)
            })();
            match load_result {
                Ok(runtime) => {
                    let methods = service_methods(&entry.manifest, &interface_path);
                    loaded_services.insert(
                        service_id.clone(),
                        LoadedService {
                            runtime: Arc::downgrade(&runtime),
                            methods,
                            api_version,
                        },
                    );
                    keepalive.push(runtime);
                    status.available = true;
                    status.phase = "available".into();
                    let _ = core.audit_event(
                        "kernel",
                        "kernel",
                        "kernel.service.load",
                        service_id,
                        Some(&pin.artifact_sha256),
                        None,
                        "ok",
                        &format!("interface={interface_path} api_version={api_version}"),
                    );
                }
                Err(error) => {
                    status.phase = "failed".into();
                    status.error = Some(error.to_string());
                    let _ = core.audit_event(
                        "kernel",
                        "kernel",
                        "kernel.service.load",
                        service_id,
                        Some(&pin.artifact_sha256),
                        None,
                        error.kernel_code().unwrap_or("error"),
                        &error.to_string(),
                    );
                }
            }
            states.insert(service_id.clone(), status);
        }

        if pins_changed {
            let mut updated = meta.clone();
            updated.service_pins = new_pins;
            if updated.base_revision == 0 {
                updated.base_revision = clevis_repo::Repo::open_data_dir(&core.profile.data_dir)
                    .ok()
                    .and_then(|repo| repo.head().ok())
                    .map(|head| head.revision.max(1))
                    .unwrap_or(1);
            }
            core.control.save_kernel_meta(&updated)?;
            *core.meta.lock().map_err(lock_error)? = updated;
        }
        {
            let mut services = core.services.lock().map_err(lock_error)?;
            services.loaded = loaded_services;
            services.statuses = states;
        }
        self.kernel
            .service_runtimes
            .lock()
            .map_err(lock_error)?
            .extend(keepalive);
        Ok(())
    }
}

fn build_kernel_service_spec(manifest: &Manifest, entry: &CatalogEntry) -> PluginSpec {
    let effective = manifest.effective_services(None);
    PluginSpec {
        id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        services: effective
            .iter()
            .map(|service| service.effective_path.clone())
            .collect(),
        logical_services: effective
            .iter()
            .map(|service| service.logical_path.clone())
            .collect(),
        imports: manifest
            .imports
            .iter()
            .map(|import| import.path.clone())
            .collect(),
        interfaces: interface_catalog(manifest, None),
        declared_mount: manifest.plugin.mount.clone(),
        mount: None,
        interface_hash: manifest.interface_hash(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency.max(1),
        system: true,
        layer: entry.layer,
        backend: manifest.plugin.backend.clone(),
        reloadable: false,
        persist_config: false,
        migrate_from_schema: None,
    }
}

#[allow(dead_code)]
fn _assert_permission_store_used(_: PermissionStore) {}
