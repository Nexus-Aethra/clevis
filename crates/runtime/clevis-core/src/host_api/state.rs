use super::*;

pub(super) fn state_guard(host_ctx: *mut c_void) -> Result<(String, Arc<Runtime>), CoreError> {
    if host_ctx.is_null() {
        return Err(CoreError::Plugin("null host context".into()));
    }
    let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
    let runtime = upgrade_runtime(ctx)?;
    Ok((ctx.caller_id.clone(), runtime))
}

pub(super) unsafe extern "C" fn host_state_get(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
    value_ptr: *mut u8,
    value_cap: usize,
    value_len: *mut usize,
) -> c_int {
    if value_len.is_null() || (key_len > 0 && key_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| -> c_int {
        let (caller, runtime) = match state_guard(host_ctx) {
            Ok(value) => value,
            Err(error) => return status_for_core_error(&error),
        };
        let Some(store) = runtime.state_store.as_ref() else {
            return STATUS_UNAVAILABLE;
        };
        let key = input_bytes(key_ptr, key_len);
        if key.is_empty() {
            return STATUS_ERROR;
        }
        let full_key = state_key(&caller, key);
        match store.get(&full_key) {
            Ok(Some(bytes)) => unsafe { write_bytes(value_ptr, value_cap, value_len, &bytes) },
            Ok(None) => {
                unsafe {
                    *value_len = 0;
                }
                STATUS_NOT_FOUND
            }
            Err(error) => {
                eprintln!("host state_get failed: {error}");
                STATUS_ERROR
            }
        }
    });
    result.unwrap_or(STATUS_ERROR)
}

pub(super) unsafe extern "C" fn host_state_set(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
    value_ptr: *const u8,
    value_len: usize,
) -> c_int {
    if (key_len > 0 && key_ptr.is_null()) || (value_len > 0 && value_ptr.is_null()) {
        return STATUS_ERROR;
    }
    status_call(|| {
        let (caller, runtime) = state_guard(host_ctx)?;
        let Some(store) = runtime.state_store.as_ref() else {
            return Err(CoreError::NotSupported("state store unavailable".into()));
        };
        let key = input_bytes(key_ptr, key_len);
        if key.is_empty() {
            return Err(CoreError::Plugin("empty state key".into()));
        }
        let value = input_bytes(value_ptr, value_len);
        store
            .set(&state_key(&caller, key), value)
            .map_err(CoreError::Plugin)
    })
}

pub(super) unsafe extern "C" fn host_state_delete(
    host_ctx: *mut c_void,
    key_ptr: *const u8,
    key_len: usize,
) -> c_int {
    if key_len > 0 && key_ptr.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(|| -> c_int {
        let (caller, runtime) = match state_guard(host_ctx) {
            Ok(value) => value,
            Err(error) => return status_for_core_error(&error),
        };
        let Some(store) = runtime.state_store.as_ref() else {
            return STATUS_UNAVAILABLE;
        };
        let key = input_bytes(key_ptr, key_len);
        if key.is_empty() {
            return STATUS_ERROR;
        }
        match store.delete(&state_key(&caller, key)) {
            Ok(true) => STATUS_OK,
            Ok(false) => STATUS_NOT_FOUND,
            Err(error) => {
                eprintln!("host state_delete failed: {error}");
                STATUS_ERROR
            }
        }
    });
    result.unwrap_or(STATUS_ERROR)
}

pub(super) fn state_key(plugin_id: &str, key: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(7 + plugin_id.len() + key.len());
    full.extend_from_slice(b"state\0");
    full.extend_from_slice(plugin_id.as_bytes());
    full.push(0);
    full.extend_from_slice(key);
    full
}
