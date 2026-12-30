use super::*;
use crate::invocation::resolve_vkernel;
use crate::kernel::KernelCore;
use clevis_kernel_api::{decode_request, encode_response};

pub(crate) fn kernel_call_context(
    ctx: &HostCallContext,
) -> Result<(Arc<KernelCore>, VKernelId), CoreError> {
    let runtime = upgrade_runtime(ctx)?;
    let core = runtime
        .kernel_core()
        .cloned()
        .ok_or_else(|| CoreError::NotSupported("kernel data plane is not attached".into()))?;
    let vk = resolve_vkernel(ctx.home_vkernel.as_ref()).ok_or_else(|| {
        CoreError::Policy("no v-kernel context is active for this kernel data call".into())
    })?;
    Ok((core, vk))
}

/// HostApi v11: returns the active/bound logical v-kernel id, or
/// `STATUS_NOT_FOUND` when running in kernel/internal scope without one.
pub(super) unsafe extern "C" fn host_vkernel_id(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        Ok::<Option<Vec<u8>>, CoreError>(
            resolve_vkernel(ctx.home_vkernel.as_ref()).map(|vk| vk.as_str().as_bytes().to_vec()),
        )
    });
    match result {
        Ok(Ok(Some(bytes))) => unsafe {
            write_bytes(response_ptr, response_cap, response_len, &bytes)
        },
        Ok(Ok(None)) => {
            unsafe {
                *response_len = 0;
            }
            STATUS_NOT_FOUND
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

/// HostApi v10 data callback. Decodes a logical `KernelDataRequest`, lets the
/// kernel broker resolve `(v-kernel, caller)` from this call context and the
/// mapping registry, and encodes the `KernelDataResponse`. The payload never
/// supplies v-kernel/store/physical identity.
pub(super) unsafe extern "C" fn host_kernel_data_call(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| -> Result<Vec<u8>, CoreError> {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let bytes = input_bytes(request_ptr, request_len);
        let request = decode_request(bytes).map_err(|error| CoreError::Kernel {
            code: "DATA_VALIDATION".into(),
            message: format!("decode kernel data request: {error}"),
        })?;
        let (core, vk) = match kernel_call_context(ctx) {
            Ok(value) => value,
            Err(error) => {
                // Still return a structured failure response so the plugin SDK
                // reports a DATA_* code instead of a generic host error.
                let error = clevis_kernel_api::DataError::new(
                    clevis_kernel_api::DataErrorCode::AccessDenied,
                    error.to_string(),
                );
                let response =
                    clevis_kernel_api::KernelDataResponse::failure(request.request_id, error);
                return encode_response(&response).map_err(CoreError::from);
            }
        };
        let runtime = upgrade_runtime(ctx)?;
        let (effective_caller, mount) = if ctx.home_vkernel.is_some() {
            (
                ctx.caller_id.clone(),
                runtime.plugin_mounts().get(&ctx.caller_id).cloned(),
            )
        } else {
            // Kernel-public services have no home v-kernel: they act on
            // behalf of the active v-kernel call scope (caller + mount).
            match crate::invocation::current_invocation_scope() {
                Some(scope) => (scope.caller_id, scope.mount),
                None => {
                    let error = clevis_kernel_api::DataError::new(
                        clevis_kernel_api::DataErrorCode::AccessDenied,
                        "kernel data call requires an active v-kernel call context",
                    );
                    let response =
                        clevis_kernel_api::KernelDataResponse::failure(request.request_id, error);
                    return encode_response(&response).map_err(CoreError::from);
                }
            }
        };
        if let clevis_kernel_api::KernelDataOp::CheckPermission { target, service } = &request.op {
            let response = permission_query_response(
                &runtime,
                &effective_caller,
                request.request_id,
                target.as_deref(),
                service,
            );
            return encode_response(&response).map_err(CoreError::from);
        }
        let response = core.execute_host_data_call(&vk, &effective_caller, mount, request);
        encode_response(&response).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(error)) => {
            eprintln!("host kernel_data_call failed: {error}");
            unsafe {
                *response_len = 0;
            }
            status_for_service_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

fn status_for_service_error(error: &CoreError) -> c_int {
    if let CoreError::Kernel { code, .. } = error {
        return match code.as_str() {
            "KERNEL_SERVICE_UNAVAILABLE" => STATUS_UNAVAILABLE,
            "KERNEL_SERVICE_METHOD_UNSUPPORTED" | "NOT_SUPPORTED" => STATUS_NOT_SUPPORTED,
            "DATA_ACCESS_DENIED" | "PERMISSION_DENIED" => STATUS_PERMISSION_DENIED,
            "DATA_NOT_FOUND" | "NOT_FOUND" => STATUS_NOT_FOUND,
            _ => STATUS_ERROR,
        };
    }
    status_for_core_error(error)
}

/// HostApi v10 kernel-public service callback. The kernel validates the
/// v-kernel's selected `kernel_services`, pinned/loaded service state, caller
/// membership and API method, then dispatches on the kernel layer with the
/// active v-kernel scope (no physical handle ever crosses the boundary).
pub(super) unsafe extern "C" fn host_kernel_service_call(
    host_ctx: *mut c_void,
    service_ptr: *const u8,
    service_len: usize,
    method_ptr: *const u8,
    method_len: usize,
    payload_ptr: *const u8,
    payload_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| -> Result<Vec<u8>, CoreError> {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let service = input_str(service_ptr, service_len, "kernel service")?;
        let method = input_str(method_ptr, method_len, "kernel service method")?;
        let payload = input_bytes(payload_ptr, payload_len);
        let runtime = upgrade_runtime(ctx)?;
        let core = runtime
            .kernel_core()
            .cloned()
            .ok_or_else(|| CoreError::NotSupported("kernel data plane is not attached".into()))?;
        let vk = resolve_vkernel(ctx.home_vkernel.as_ref()).ok_or_else(|| {
            CoreError::Policy("no v-kernel context is active for this kernel service call".into())
        })?;
        let plugin_caller = ctx.caller_id.clone();
        let scope = crate::invocation::current_invocation_scope();
        let rpc_caller = scope
            .as_ref()
            .map(|scope| scope.caller_id.clone())
            .unwrap_or_else(|| plugin_caller.clone());
        let mount = if ctx.home_vkernel.is_some() {
            runtime.plugin_mounts().get(&rpc_caller).cloned()
        } else {
            scope.and_then(|scope| scope.mount)
        };
        core.kernel_service_call(
            &vk,
            &plugin_caller,
            &rpc_caller,
            mount,
            service,
            method,
            payload,
        )
    });
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(error)) => {
            eprintln!("host kernel_service_call failed: {error}");
            unsafe {
                *response_len = 0;
            }
            status_for_service_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invocation::{enter_invocation_scope, InvocationScope};
    use clevis_kernel_api::VKernelId;
    use std::sync::Weak;

    fn context(home: Option<VKernelId>) -> HostCallContext {
        HostCallContext {
            runtime: Weak::new(),
            caller_id: "plugin-under-test".into(),
            generation_id: 1,
            home_vkernel: home,
        }
    }

    fn read_vkernel_id(ctx: &HostCallContext) -> (c_int, Vec<u8>) {
        let mut buffer = [0u8; 64];
        let mut len = 0usize;
        let status = unsafe {
            host_vkernel_id(
                ctx as *const HostCallContext as *mut c_void,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut len,
            )
        };
        (status, buffer[..len.min(buffer.len())].to_vec())
    }

    #[test]
    fn vkernel_id_prefers_active_scope_then_home_and_returns_not_found() {
        let alpha = VKernelId::parse("alpha").unwrap();
        let beta = VKernelId::parse("beta").unwrap();
        let vkernel_ctx = context(Some(alpha.clone()));
        let public_ctx = context(None);

        let (status, bytes) = read_vkernel_id(&vkernel_ctx);
        assert_eq!(status, STATUS_OK);
        assert_eq!(bytes, b"alpha");

        let (status, bytes) = read_vkernel_id(&public_ctx);
        assert_eq!(status, STATUS_NOT_FOUND);
        assert!(bytes.is_empty());

        {
            let _guard = enter_invocation_scope(
                InvocationScope::new("host").with_vkernel(Some(beta.clone())),
            );
            let (status, bytes) = read_vkernel_id(&vkernel_ctx);
            assert_eq!(status, STATUS_OK);
            assert_eq!(bytes, b"beta");
            let (status, bytes) = read_vkernel_id(&public_ctx);
            assert_eq!(status, STATUS_OK);
            assert_eq!(bytes, b"beta");
        }
        let (status, bytes) = read_vkernel_id(&vkernel_ctx);
        assert_eq!(status, STATUS_OK);
        assert_eq!(bytes, b"alpha");
    }
}

/// Evaluates a `KernelDataOp::CheckPermission` query without exposing the global
/// permission table. Self queries and control-read callers are allowed for any
/// target; a mounted plugin may query callers on capability paths inside its own
/// service mount subtree (e.g. ui-bridge checking `/ui/custom-components`).
fn permission_query_response(
    runtime: &super::Runtime,
    effective_caller: &str,
    request_id: u64,
    target: Option<&str>,
    service: &str,
) -> clevis_kernel_api::KernelDataResponse {
    let Some(canonical) = clevis_rpc::canonical_grant_path(service) else {
        return clevis_kernel_api::KernelDataResponse::failure(
            request_id,
            clevis_kernel_api::DataError::new(
                clevis_kernel_api::DataErrorCode::Validation,
                format!("invalid permission service path: {service}"),
            ),
        );
    };
    let query_plugin = target.unwrap_or(effective_caller).trim();
    if query_plugin.is_empty() || query_plugin.len() > 128 {
        return clevis_kernel_api::KernelDataResponse::failure(
            request_id,
            clevis_kernel_api::DataError::new(
                clevis_kernel_api::DataErrorCode::Validation,
                "target plugin id must be 1..=128 bytes",
            ),
        );
    }
    // Capability introspection on non-/system namespaces is permitted between plugins
    // (e.g. ui-bridge checking whether a publisher holds /ui/custom-components).
    // Probing /system grants of another plugin still requires control-read authority.
    let allowed_query = query_plugin == effective_caller
        || runtime.authorize_control_read(effective_caller).is_ok()
        || !clevis_rpc::is_system_path(&canonical);
    if !allowed_query {
        return clevis_kernel_api::KernelDataResponse::failure(
            request_id,
            clevis_kernel_api::DataError::new(
                clevis_kernel_api::DataErrorCode::AccessDenied,
                "caller is not allowed to query that plugin's permission on this path",
            ),
        );
    }
    let allowed = runtime.allows(query_plugin, &canonical);
    clevis_kernel_api::KernelDataResponse::success_with_payload(request_id, vec![u8::from(allowed)])
}

#[cfg(test)]
mod permission_query_tests {
    use super::*;

    fn test_runtime() -> std::sync::Arc<super::super::Runtime> {
        let mut store = clevis_rpc::PermissionStore::default();
        store.grant("ui-demo", "/ui/custom-components");
        std::sync::Arc::new(super::super::Runtime::new(store))
    }

    #[test]
    fn bridge_can_query_capability_and_rpc_mount_grant_does_not_imply_capability() {
        let rt = test_runtime();
        let resp = permission_query_response(
            &rt,
            "ui-bridge",
            7,
            Some("ui-demo"),
            "/ui/custom-components",
        );
        assert!(resp.ok, "{:?}", resp.error);
        assert_eq!(resp.payload, Some(vec![1]));

        let no = permission_query_response(
            &rt,
            "ui-bridge",
            8,
            Some("other-plugin"),
            "/ui/custom-components",
        );
        assert!(no.ok);
        assert_eq!(no.payload, Some(vec![0]));

        // Holding capability does not grant bridge RPC access.
        assert!(!rt.allows("ui-demo", "/ui/bridge"));
        assert!(rt.allows("ui-demo", "/ui/custom-components"));

        // Holding RPC mount permission /ui/bridge must NOT imply the sibling capability.
        let mut rpc_only = clevis_rpc::PermissionStore::default();
        rpc_only.grant("publisher", "/ui/bridge");
        let rt2 = std::sync::Arc::new(super::super::Runtime::new(rpc_only));
        let implied = permission_query_response(
            &rt2,
            "ui-bridge",
            9,
            Some("publisher"),
            "/ui/custom-components",
        );
        assert!(implied.ok);
        assert_eq!(implied.payload, Some(vec![0]));
    }

    #[test]
    fn system_paths_protected_while_self_and_non_system_queries_allowed() {
        let mut store = clevis_rpc::PermissionStore::default();
        store.grant("ui-demo", "/system/secret");
        store.grant("ui-demo", "/ui/custom-components");
        let rt = std::sync::Arc::new(super::super::Runtime::new(store));

        let denied_sys =
            permission_query_response(&rt, "plugin-c", 10, Some("ui-demo"), "/system/secret");
        assert!(!denied_sys.ok);

        let non_sys = permission_query_response(
            &rt,
            "plugin-c",
            11,
            Some("ui-demo"),
            "/ui/custom-components",
        );
        assert!(non_sys.ok);
        assert_eq!(non_sys.payload, Some(vec![1]));
        let non_sys_other = permission_query_response(
            &rt,
            "plugin-c",
            14,
            Some("other-plugin"),
            "/ui/custom-components",
        );
        assert!(non_sys_other.ok);
        assert_eq!(non_sys_other.payload, Some(vec![0]));

        // Self-query on /system is permitted by query authz, though Runtime::allows
        // still refuses /system grants for non-system identities.
        let self_sys = permission_query_response(&rt, "ui-demo", 12, None, "/system/secret");
        assert!(self_sys.ok);
        assert_eq!(self_sys.payload, Some(vec![0]));

        let self_cap = permission_query_response(&rt, "ui-demo", 13, None, "/ui/custom-components");
        assert!(self_cap.ok);
        assert_eq!(self_cap.payload, Some(vec![1]));
    }
}
