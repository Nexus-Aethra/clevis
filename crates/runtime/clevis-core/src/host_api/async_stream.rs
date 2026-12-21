use super::*;

pub(super) unsafe extern "C" fn host_invoke_async(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    task_id_out: *mut u64,
) -> c_int {
    if host_ctx.is_null() || task_id_out.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let bytes = input_bytes(request_ptr, request_len);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<u64, CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            let request: RpcRequest = bincode::deserialize(bytes)?;
            runtime.invoke_async(&ctx.caller_id, request)
        },
    ));
    match result {
        Ok(Ok(id)) => {
            unsafe {
                *task_id_out = id;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_task_await(
    host_ctx: *mut c_void,
    task_id: u64,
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
        let response = runtime.await_task(&ctx.caller_id, task_id)?;
        bincode::serialize(&response).map_err(CoreError::from)
    })
}

pub(super) unsafe extern "C" fn host_task_status(
    host_ctx: *mut c_void,
    task_id: u64,
    state_out: *mut u32,
) -> c_int {
    if host_ctx.is_null() || state_out.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        match runtime.task_status(&ctx.caller_id, task_id) {
            Some(state) => {
                unsafe {
                    *state_out = state.as_u32();
                }
                STATUS_OK
            }
            None => STATUS_NOT_FOUND,
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}

pub(super) unsafe extern "C" fn host_task_cancel(host_ctx: *mut c_void, task_id: u64) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        match runtime.cancel_task(&ctx.caller_id, task_id) {
            Some(_) => STATUS_OK,
            None => STATUS_NOT_FOUND,
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}

pub(super) unsafe extern "C" fn host_invoke_stream(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    stream_id_out: *mut u64,
) -> c_int {
    if host_ctx.is_null() || stream_id_out.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let bytes = input_bytes(request_ptr, request_len);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<u64, CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            let request: RpcRequest = bincode::deserialize(bytes)?;
            runtime.open_stream(&ctx.caller_id, request)
        },
    ));
    match result {
        Ok(Ok(id)) => {
            unsafe {
                *stream_id_out = id;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_stream_next(
    host_ctx: *mut c_void,
    stream_id: u64,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        match runtime.peek_stream(&ctx.caller_id, stream_id) {
            Ok(Some(bytes)) => {
                let status =
                    unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) };
                if status == STATUS_OK {
                    let _ = runtime.advance_stream(&ctx.caller_id, stream_id);
                }
                status
            }
            Ok(None) => {
                unsafe {
                    *response_len = 0;
                }
                STATUS_NOT_FOUND
            }
            Err(error) => status_for_core_error(&error),
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}

pub(super) unsafe extern "C" fn host_stream_cancel(host_ctx: *mut c_void, stream_id: u64) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        match runtime.cancel_stream(&ctx.caller_id, stream_id) {
            Ok(true) => STATUS_OK,
            Ok(false) => STATUS_NOT_FOUND,
            Err(error) => status_for_core_error(&error),
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}
