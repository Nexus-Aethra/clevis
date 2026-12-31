use clevis_manifest::Manifest;
use clevis_rpc::{RpcRequest, RPC_VERSION};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use super::meta::KernelServicePin;
use super::{Kernel, KernelCore};
use crate::invocation::{enter_invocation_scope, InvocationScope};
use crate::runtime::Runtime;
use crate::CoreError;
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

pub(crate) fn service_interface(service_id: &str, manifest: &Manifest) -> Option<(String, u32)> {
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

pub(crate) fn service_methods(
    manifest: &Manifest,
    interface_path: &str,
) -> BTreeMap<String, String> {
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

pub(crate) fn pin_for_entry(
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
        crate::instance::InstanceController::new(self).initialize_kernel_services()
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
                "kernel service is not enabled in kernel meta",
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
