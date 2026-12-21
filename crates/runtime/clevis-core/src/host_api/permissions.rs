use super::*;

pub(super) unsafe extern "C" fn host_grant(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let _bytes = input_bytes(request_ptr, request_len);
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let _runtime = upgrade_runtime(ctx)?;
        Err(CoreError::NotSupported(
            "host.grant is disabled; use authenticated host control grant".into(),
        ))
    })
}

pub(super) unsafe extern "C" fn host_revoke(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let _bytes = input_bytes(request_ptr, request_len);
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let _runtime = upgrade_runtime(ctx)?;
        Err(CoreError::NotSupported(
            "host.revoke is disabled; use authenticated host control revoke".into(),
        ))
    })
}

pub(super) unsafe extern "C" fn host_permissions(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/snapshot")
            && !runtime.allows(&ctx.caller_id, "/system/cli/status")
        {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/snapshot".into(),
            });
        }
        let permissions = runtime.permissions();
        bincode::serialize(&permissions).map_err(CoreError::from)
    })
}

pub(super) unsafe extern "C" fn host_plugin_mounts(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/snapshot")
            && !runtime.allows(&ctx.caller_id, "/system/cli/status")
        {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/snapshot".into(),
            });
        }
        let mounts = runtime.plugin_mounts();
        bincode::serialize(&mounts).map_err(CoreError::from)
    })
}
