use super::*;

pub(super) unsafe extern "C" fn host_invoke(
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
    let request_bytes = input_bytes(request_ptr, request_len);
    let request_id = decode_request(request_bytes)
        .map(|request| request.id)
        .unwrap_or(0);
    let result = std::panic::catch_unwind(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        let request = match decode_request(request_bytes) {
            Ok(request) => request,
            Err(error) => {
                return Ok(encode_response(&RpcResponse {
                    version: RPC_VERSION,
                    id: request_id,
                    ok: false,
                    payload: Vec::new(),
                    error: Some(RpcError::new("DECODE", error.to_string())),
                })
                .map_err(CoreError::from)?);
            }
        };
        let response = match runtime.invoke(&ctx.caller_id, request) {
            Ok(response) => response,
            Err(error) => RpcResponse {
                version: RPC_VERSION,
                id: request_id,
                ok: false,
                payload: Vec::new(),
                error: Some(rpc_error_from_core(&error)),
            },
        };
        encode_response(&response).map_err(CoreError::from)
    });
    let encoded = match result {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            let response = RpcResponse {
                version: RPC_VERSION,
                id: request_id,
                ok: false,
                payload: Vec::new(),
                error: Some(RpcError::new("HOST_ERROR", error.to_string())),
            };
            encode_response(&response).unwrap_or_default()
        }
        Err(_) => {
            let response = RpcResponse {
                version: RPC_VERSION,
                id: request_id,
                ok: false,
                payload: Vec::new(),
                error: Some(RpcError::new("PANIC", "host invoke panicked")),
            };
            encode_response(&response).unwrap_or_default()
        }
    };
    unsafe { write_bytes(response_ptr, response_cap, response_len, &encoded) }
}

pub(super) unsafe extern "C" fn host_reload(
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
        // Privileged reload/admission must go through the authenticated host
        // control plane, where trust verification and persistence are atomic
        // with the runtime switch. A plugin-supplied system flag would bypass
        // signature checks.
        Err(CoreError::NotSupported(
            "host.reload is disabled; use authenticated plugin.reload or plugin.admit".into(),
        ))
    })
}

pub(super) unsafe extern "C" fn host_status(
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
        if !runtime.allows(&ctx.caller_id, "/system/cli/status")
            && !runtime.allows(&ctx.caller_id, "/system/cli/snapshot")
        {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/status".into(),
            });
        }
        let status = runtime.status()?;
        bincode::serialize(&status).map_err(CoreError::from)
    })
}
