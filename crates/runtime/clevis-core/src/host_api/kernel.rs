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

/// HostApi v10: returns the active/bound logical v-kernel id, or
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
        let mount = runtime.plugin_mounts().get(&ctx.caller_id).cloned();
        let response = core.execute_host_data_call(&vk, &ctx.caller_id, mount, request);
        encode_response(&response).map_err(CoreError::from)
    });
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(error)) => {
            eprintln!("host kernel_data_call failed: {error}");
            unsafe {
                *response_len = 0;
            }
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

/// HostApi v10 kernel-public service callback. P3 validates the v-kernel's
/// selected `kernel_services` and returns a clear NOT_SUPPORTED error because
/// kernel-public plugins are not implemented until P4.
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
        let (core, vk) = kernel_call_context(ctx)?;
        core.kernel_service_call(&vk, &ctx.caller_id, service, method, payload)
    });
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(error)) => {
            eprintln!("host kernel_service_call failed: {error}");
            unsafe {
                *response_len = 0;
            }
            status_for_core_error(&error)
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
