use super::*;
use crate::invocation::resolve_vkernel;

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

/// HostApi v10 data callback. P2 defines the ABI/SDK boundary and protocol
/// types; the actual kernel data broker/runtime lands in P3/P4, so calls are
/// rejected with `STATUS_NOT_SUPPORTED` until then.
pub(super) unsafe extern "C" fn host_kernel_data_call(
    host_ctx: *mut c_void,
    _request_ptr: *const u8,
    _request_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    unsafe {
        *response_len = 0;
    }
    STATUS_NOT_SUPPORTED
}

/// HostApi v10 kernel-public service callback (P3/P4 kernel service
/// registry target; P2 has no kernel service layer yet).
pub(super) unsafe extern "C" fn host_kernel_service_call(
    host_ctx: *mut c_void,
    _service_ptr: *const u8,
    _service_len: usize,
    _method_ptr: *const u8,
    _method_len: usize,
    _payload_ptr: *const u8,
    _payload_len: usize,
    _response_ptr: *mut u8,
    _response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    unsafe {
        *response_len = 0;
    }
    STATUS_NOT_SUPPORTED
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
