use super::*;

pub(super) unsafe extern "C" fn host_event_publish(
    host_ctx: *mut c_void,
    topic_ptr: *const u8,
    topic_len: usize,
    payload_ptr: *const u8,
    payload_len: usize,
) -> c_int {
    if host_ctx.is_null()
        || (topic_len > 0 && topic_ptr.is_null())
        || (payload_len > 0 && payload_ptr.is_null())
    {
        return STATUS_ERROR;
    }
    status_call(|| {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        let topic = input_str(topic_ptr, topic_len, "event topic")?;
        let payload = input_bytes(payload_ptr, payload_len);
        runtime.publish_event(&ctx.caller_id, topic, payload)?;
        Ok(())
    })
}

pub(super) unsafe extern "C" fn host_event_subscribe(
    host_ctx: *mut c_void,
    topic_ptr: *const u8,
    topic_len: usize,
    subscription_id: *mut u64,
) -> c_int {
    if host_ctx.is_null() || subscription_id.is_null() || (topic_len > 0 && topic_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<u64, CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            let topic = input_str(topic_ptr, topic_len, "event topic")?;
            runtime.subscribe_event(&ctx.caller_id, Some(ctx.generation_id), topic)
        },
    ));
    match result {
        Ok(Ok(id)) => {
            unsafe {
                *subscription_id = id;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_event_poll(
    host_ctx: *mut c_void,
    subscription_id: u64,
    timeout_ms: u64,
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
        let timeout = Duration::from_millis(timeout_ms.min(30_000));
        match runtime.peek_event(&ctx.caller_id, subscription_id, timeout) {
            Ok(Some(bytes)) => {
                let status =
                    unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) };
                if status == STATUS_OK {
                    let _ = runtime.advance_event(&ctx.caller_id, subscription_id);
                }
                status
            }
            Ok(None) => {
                unsafe {
                    *response_len = 0;
                }
                STATUS_TIMEOUT
            }
            Err(error) => status_for_core_error(&error),
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}

pub(super) unsafe extern "C" fn host_event_unsubscribe(
    host_ctx: *mut c_void,
    subscription_id: u64,
) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        match runtime.unsubscribe_event(&ctx.caller_id, subscription_id) {
            Ok(true) => STATUS_OK,
            Ok(false) => STATUS_NOT_FOUND,
            Err(error) => status_for_core_error(&error),
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}
