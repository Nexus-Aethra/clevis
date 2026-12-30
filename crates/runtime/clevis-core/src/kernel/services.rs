use clevis_manifest::{Layer, Manifest};
use clevis_rpc::{interface_catalog, PermissionStore, RpcRequest, RPC_VERSION};
use clevis_trust::verify_library;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use super::meta::KernelServicePin;
use super::{Kernel, KernelCore};
use crate::invocation::{enter_invocation_scope, InvocationScope};
use crate::runtime::Runtime;
use crate::{CoreError, PluginSpec};
use clevis_kernel_api::VKernelId;

/// Admin/test view of one enabled kernel-public service. Contains no physical
/// paths, store uids or plugin data.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct KernelServiceStatus {
    pub id: String,
    pub enabled: bool,
    pub available: bool,
    pub phase: String,
    pub version: Option<String>,
    pub layer: Option<String>,
    pub interface_hash: Option<String>,
    pub api_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LoadedService {
    pub runtime: Weak<Runtime>,
    pub methods: BTreeMap<String, String>,
    pub api_version: u32,
}

#[derive(Debug, Default)]
pub(crate) struct KernelServices {
    pub loaded: BTreeMap<String, LoadedService>,
    pub statuses: BTreeMap<String, KernelServiceStatus>,
}

fn service_interface(service_id: &str, manifest: &Manifest) -> Option<(String, u32)> {
    let preferred = format!("/system/{service_id}/service");
    let fallback = format!("/system/{service_id}");
    for path in [preferred, fallback] {
        if let Some(provide) = manifest
            .provides
            .iter()
            .find(|provide| provide.path == path)
        {
            return Some((path, provide.version));
        }
    }
    None
}

fn service_methods(manifest: &Manifest, interface_path: &str) -> BTreeMap<String, String> {
    let mut methods = BTreeMap::new();
    if let Some(provide) = manifest
        .provides
        .iter()
        .find(|provide| provide.path == interface_path)
    {
        for method in &provide.methods {
            methods.insert(method.name.clone(), interface_path.to_string());
        }
    }
    methods
}

fn pin_for_entry(
    entry: &super::catalog::CatalogEntry,
    api_version: u32,
) -> Result<KernelServicePin, CoreError> {
    let artifact_sha256 = entry.artifact_sha256.clone().ok_or_else(|| {
        CoreError::kernel(
            "ARTIFACT_MISSING",
            format!("artifact for kernel service {} is missing", entry.plugin_id),
        )
    })?;
    Ok(KernelServicePin {
        version: entry.manifest.plugin.version.clone(),
        layer: entry.layer.as_str().to_string(),
        artifact_sha256,
        manifest_sha256: entry.manifest_sha256.clone(),
        interface_hash: format!("{:016x}", entry.manifest.interface_hash()),
        state_schema: entry.manifest.plugin.state_schema,
        trust_class: entry.trust_class.clone(),
        api_version,
    })
}

impl Kernel {
    pub(crate) fn initialize_kernel_services(self: &Arc<Self>) -> Result<(), CoreError> {
        let core = self.core.clone();
        let meta = core
            .meta
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?
            .clone();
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
                        "PIN_MISMATCH: kernel service {service_id} artifact does not match kernel.json pin"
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
            let library = match entry.library_path() {
                Ok(path) => path.to_path_buf(),
                Err(error) => {
                    status.phase = "failed".into();
                    status.error = Some(error.to_string());
                    states.insert(service_id.clone(), status);
                    continue;
                }
            };
            let load_result = (|| -> Result<Arc<Runtime>, CoreError> {
                verify_library(
                    &library,
                    &entry.manifest,
                    &core.trust_store,
                    core.trust_policy,
                    true,
                )
                .map_err(|error| {
                    CoreError::kernel(
                        "TRUST_DENIED",
                        format!("trust check kernel service {service_id}: {error}"),
                    )
                })?;
                let runtime = Arc::new(
                    Runtime::with_policy(
                        PermissionStore::default(),
                        Duration::from_millis(core.profile.retire_delay_ms),
                        Duration::from_millis(core.profile.drain_timeout_ms),
                    )
                    .with_library_cache(core.library_cache.clone())
                    .with_kernel_public(core.clone()),
                );
                let spec = build_kernel_service_spec(&entry.manifest, &entry);
                runtime.load_plugin(&library, spec, b"{}")?;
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
            super::meta::write_json_file(
                &core.profile.kernel_json_file(),
                &updated,
                "KERNEL_META_WRITE_FAILED",
            )?;
            *core
                .meta
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))? =
                updated;
        }
        {
            let mut services = core
                .services
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel services lock poisoned"))?;
            services.loaded = loaded_services;
            services.statuses = states;
        }
        self.service_runtimes
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "service runtime lock poisoned"))?
            .extend(keepalive);
        Ok(())
    }
}

fn build_kernel_service_spec(
    manifest: &Manifest,
    entry: &super::catalog::CatalogEntry,
) -> PluginSpec {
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

fn map_service_rpc_error(caller: &str, service: &str, error: clevis_rpc::RpcError) -> CoreError {
    match error.code.as_str() {
        "PERMISSION_DENIED" | "DATA_ACCESS_DENIED" => CoreError::PermissionDenied {
            caller: caller.to_string(),
            service: format!("kernel:{service}"),
        },
        "NOT_FOUND" | "DATA_NOT_FOUND" => CoreError::NotFound(error.message),
        "NOT_SUPPORTED" => CoreError::NotSupported(error.message),
        _ => CoreError::kernel(error.code, error.message),
    }
}

impl KernelCore {
    pub(crate) fn kernel_service_call(
        &self,
        vk_id: &VKernelId,
        caller_plugin_id: &str,
        requester: &str,
        mount: Option<String>,
        service: &str,
        method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, CoreError> {
        let object = format!("{service}/{method}");
        let record = self.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if !record
            .kernel_services
            .iter()
            .any(|selected| selected == service)
        {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_plugin_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "PERMISSION_DENIED",
                "service is not selected by this v-kernel",
            );
            return Err(CoreError::PermissionDenied {
                caller: caller_plugin_id.to_string(),
                service: format!("kernel:{service}"),
            });
        }
        let trusted_caller = matches!(caller_plugin_id, "cli" | "host" | "cli-control");
        let virtual_member = crate::vkernel::virtual_plugins::is_virtual_plugin_member(
            self,
            &record,
            caller_plugin_id,
        );
        if !trusted_caller
            && !record.plugins.iter().any(|id| id == caller_plugin_id)
            && !virtual_member
        {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_plugin_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "PERMISSION_DENIED",
                "caller plugin is not part of this v-kernel",
            );
            return Err(CoreError::PermissionDenied {
                caller: caller_plugin_id.to_string(),
                service: format!("kernel:{service}"),
            });
        }
        let enabled = self
            .meta
            .lock()
            .map(|meta| meta.kernel_services.iter().any(|id| id == service))
            .unwrap_or(false);
        if !enabled {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_plugin_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "KERNEL_SERVICE_UNAVAILABLE",
                "kernel service is not enabled in kernel.json",
            );
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!("kernel service {service} is not enabled by the kernel"),
            ));
        }
        let (loaded, unavailable_reason) = {
            let services = self
                .services
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel services lock poisoned"))?;
            let loaded = services.loaded.get(service).cloned();
            let reason = services
                .statuses
                .get(service)
                .and_then(|status| status.error.clone());
            (loaded, reason)
        };
        let Some(loaded) = loaded else {
            let reason = unavailable_reason.unwrap_or_else(|| "service is not loaded".into());
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_plugin_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "KERNEL_SERVICE_UNAVAILABLE",
                &reason,
            );
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!("kernel service {service} is unavailable: {reason}"),
            ));
        };
        let Some(interface_path) = loaded.methods.get(method).cloned() else {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_plugin_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "KERNEL_SERVICE_METHOD_UNSUPPORTED",
                "method is not declared on the kernel service interface",
            );
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_METHOD_UNSUPPORTED",
                format!("kernel service method {service}.{method} is not supported"),
            ));
        };
        let Some(runtime) = loaded.runtime.upgrade() else {
            let _ = self.audit_event(
                vk_id.as_str(),
                caller_plugin_id,
                "kernel.service_call",
                &object,
                None,
                None,
                "KERNEL_SERVICE_UNAVAILABLE",
                "service runtime was released",
            );
            return Err(CoreError::kernel(
                "KERNEL_SERVICE_UNAVAILABLE",
                format!("kernel service {service} runtime is unavailable"),
            ));
        };
        let data_caller = if service == "storage-data" {
            requester.to_string()
        } else {
            caller_plugin_id.to_string()
        };
        let _outer = enter_invocation_scope(
            InvocationScope::new(&data_caller)
                .with_vkernel(Some(vk_id.clone()))
                .with_mount(mount.clone()),
        );
        let request = RpcRequest {
            version: RPC_VERSION,
            id: self.next_request_id(),
            service: interface_path.clone(),
            method: method.to_string(),
            payload: payload.to_vec(),
        };
        let response = runtime.invoke_direct(&data_caller, request);
        match response {
            Ok(response) if response.ok => {
                let _ = self.audit_event(
                    vk_id.as_str(),
                    caller_plugin_id,
                    "kernel.service_call",
                    &object,
                    None,
                    None,
                    "ok",
                    &format!(
                        "service={service} requester={requester} api_version={}",
                        loaded.api_version
                    ),
                );
                Ok(response.payload)
            }
            Ok(response) => {
                let error = response.error.unwrap_or_else(|| {
                    clevis_rpc::RpcError::new("SERVICE_ERROR", "kernel service call failed")
                });
                let _ = self.audit_event(
                    vk_id.as_str(),
                    caller_plugin_id,
                    "kernel.service_call",
                    &object,
                    None,
                    None,
                    &error.code,
                    &error.message,
                );
                Err(map_service_rpc_error(caller_plugin_id, service, error))
            }
            Err(error) => {
                let _ = self.audit_event(
                    vk_id.as_str(),
                    caller_plugin_id,
                    "kernel.service_call",
                    &object,
                    None,
                    None,
                    error.kernel_code().unwrap_or("error"),
                    &error.to_string(),
                );
                Err(error)
            }
        }
    }

    pub(crate) fn available_kernel_service_versions(&self) -> BTreeMap<String, u32> {
        self.services
            .lock()
            .map(|services| {
                services
                    .loaded
                    .iter()
                    .map(|(id, loaded)| (id.clone(), loaded.api_version))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn service_statuses(&self) -> Result<Vec<KernelServiceStatus>, CoreError> {
        let meta = self
            .meta
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?
            .clone();
        let services = self
            .services
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel services lock poisoned"))?;
        let mut statuses = Vec::new();
        for service_id in &meta.kernel_services {
            if let Some(status) = services.statuses.get(service_id) {
                statuses.push(status.clone());
            } else {
                statuses.push(KernelServiceStatus {
                    id: service_id.clone(),
                    enabled: true,
                    available: false,
                    phase: "unavailable".into(),
                    version: None,
                    layer: None,
                    interface_hash: None,
                    api_version: None,
                    error: Some("service has not been initialized".into()),
                });
            }
        }
        Ok(statuses)
    }
}
