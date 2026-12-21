use clevis_abi::{
    HostApi, ABI_VERSION, STATUS_BUFFER_TOO_SMALL, STATUS_CANCELLED, STATUS_ERROR,
    STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED, STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_TIMEOUT,
    STATUS_UNAVAILABLE,
};
use clevis_rpc::{
    decode_request, encode_response, PermissionRequest, ReloadRequest, RpcError, RpcRequest,
    RpcResponse, RPC_VERSION,
};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::runtime::Runtime;
use crate::{rpc_error_from_core, CoreError};

pub(crate) struct HostCallContext {
    pub(crate) runtime: Weak<Runtime>,
    pub(crate) caller_id: String,
    pub(crate) generation_id: u64,
}

pub(crate) fn host_api() -> HostApi {
    HostApi {
        abi_version: ABI_VERSION,
        invoke: host_invoke,
        reload: host_reload,
        status: host_status,
        state_get: host_state_get,
        state_set: host_state_set,
        state_delete: host_state_delete,
        grant: host_grant,
        revoke: host_revoke,
        permissions: host_permissions,
        plugin_mounts: host_plugin_mounts,
        event_publish: host_event_publish,
        event_subscribe: host_event_subscribe,
        event_poll: host_event_poll,
        event_unsubscribe: host_event_unsubscribe,
        shm_create: host_shm_create,
        shm_map: host_shm_map,
        shm_unmap: host_shm_unmap,
        invoke_async: host_invoke_async,
        task_await: host_task_await,
        task_status: host_task_status,
        task_cancel: host_task_cancel,
        invoke_stream: host_invoke_stream,
        stream_next: host_stream_next,
        stream_cancel: host_stream_cancel,
    }
}

fn status_for_core_error(error: &CoreError) -> c_int {
    match error {
        CoreError::PermissionDenied { .. } | CoreError::Policy(_) => STATUS_PERMISSION_DENIED,
        CoreError::NotFound(_) => STATUS_NOT_FOUND,
        CoreError::GenerationRetired(_) => STATUS_NOT_FOUND,
        CoreError::NotSupported(_) => STATUS_NOT_SUPPORTED,
        CoreError::Timeout(_) => STATUS_TIMEOUT,
        CoreError::Cancelled(_) => STATUS_CANCELLED,
        _ => STATUS_ERROR,
    }
}

fn response_call<F>(
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
    call: F,
) -> c_int
where
    F: FnOnce() -> Result<Vec<u8>, CoreError>,
{
    if response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call));
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(error)) => {
            eprintln!("host callback failed: {error}");
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

fn status_call<F>(call: F) -> c_int
where
    F: FnOnce() -> Result<(), CoreError>,
{
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call));
    match result {
        Ok(Ok(())) => STATUS_OK,
        Ok(Err(error)) => {
            eprintln!("host callback failed: {error}");
            status_for_core_error(&error)
        }
        Err(_) => STATUS_ERROR,
    }
}

fn upgrade_runtime(ctx: &HostCallContext) -> Result<Arc<Runtime>, CoreError> {
    ctx.runtime
        .upgrade()
        .ok_or_else(|| CoreError::Plugin("runtime dropped".into()))
}

fn input_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

fn input_str<'a>(ptr: *const u8, len: usize, label: &str) -> Result<&'a str, CoreError> {
    std::str::from_utf8(input_bytes(ptr, len))
        .map_err(|error| CoreError::Plugin(format!("{label} is not UTF-8: {error}")))
}

unsafe fn write_bytes(
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
    bytes: &[u8],
) -> c_int {
    if bytes.len() > response_cap {
        *response_len = bytes.len();
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !response_ptr.is_null() && !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), response_ptr, bytes.len());
    }
    *response_len = bytes.len();
    STATUS_OK
}

unsafe extern "C" fn host_invoke(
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

unsafe extern "C" fn host_reload(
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
    let bytes = input_bytes(request_ptr, request_len);
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/reload") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/reload".into(),
            });
        }
        let request: ReloadRequest = bincode::deserialize(bytes)?;
        let report = runtime.reload_plugin(request)?;
        bincode::serialize(&report).map_err(CoreError::from)
    })
}

unsafe extern "C" fn host_status(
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

fn state_guard(host_ctx: *mut c_void) -> Result<(String, Arc<Runtime>), CoreError> {
    if host_ctx.is_null() {
        return Err(CoreError::Plugin("null host context".into()));
    }
    let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
    let runtime = upgrade_runtime(ctx)?;
    Ok((ctx.caller_id.clone(), runtime))
}

unsafe extern "C" fn host_state_get(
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

unsafe extern "C" fn host_state_set(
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

unsafe extern "C" fn host_state_delete(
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

fn state_key(plugin_id: &str, key: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(7 + plugin_id.len() + key.len());
    full.extend_from_slice(b"state\0");
    full.extend_from_slice(plugin_id.as_bytes());
    full.push(0);
    full.extend_from_slice(key);
    full
}

fn system_grant_allowed(plugin_id: &str, service: &str) -> bool {
    if !service.starts_with("/system/") {
        return true;
    }
    matches!(plugin_id, "host" | "cli" | "cli-control")
}

unsafe extern "C" fn host_grant(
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
    let bytes = input_bytes(request_ptr, request_len);
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/grant") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/grant".into(),
            });
        }
        let request: PermissionRequest = bincode::deserialize(bytes)?;
        if !system_grant_allowed(&request.plugin_id, &request.service) {
            return Err(CoreError::Policy(format!(
                "system service {} cannot be granted to {}",
                request.service, request.plugin_id
            )));
        }
        runtime.grant(request.plugin_id, request.service);
        Ok(Vec::new())
    })
}

unsafe extern "C" fn host_revoke(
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
    let bytes = input_bytes(request_ptr, request_len);
    response_call(response_ptr, response_cap, response_len, || {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx)?;
        if !runtime.allows(&ctx.caller_id, "/system/cli/revoke") {
            return Err(CoreError::PermissionDenied {
                caller: ctx.caller_id.clone(),
                service: "/system/cli/revoke".into(),
            });
        }
        let request: PermissionRequest = bincode::deserialize(bytes)?;
        let removed = runtime.revoke(&request.plugin_id, &request.service);
        bincode::serialize(&removed).map_err(CoreError::from)
    })
}

unsafe extern "C" fn host_permissions(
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

unsafe extern "C" fn host_plugin_mounts(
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

unsafe extern "C" fn host_event_publish(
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

unsafe extern "C" fn host_event_subscribe(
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

unsafe extern "C" fn host_event_poll(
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

unsafe extern "C" fn host_event_unsubscribe(host_ctx: *mut c_void, subscription_id: u64) -> c_int {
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

unsafe extern "C" fn host_shm_create(
    host_ctx: *mut c_void,
    size: usize,
    region_id: *mut u64,
) -> c_int {
    if host_ctx.is_null() || region_id.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<u64, CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            runtime.create_region(&ctx.caller_id, ctx.generation_id, size)
        },
    ));
    match result {
        Ok(Ok(id)) => {
            unsafe {
                *region_id = id;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_shm_map(
    host_ctx: *mut c_void,
    region_id: u64,
    ptr_out: *mut *mut u8,
    len_out: *mut usize,
) -> c_int {
    if host_ctx.is_null() || ptr_out.is_null() || len_out.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<(*mut u8, usize), CoreError> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx)?;
            runtime.map_region(region_id, &ctx.caller_id, ctx.generation_id)
        },
    ));
    match result {
        Ok(Ok((ptr, len))) => {
            unsafe {
                *ptr_out = ptr;
                *len_out = len;
            }
            STATUS_OK
        }
        Ok(Err(error)) => status_for_core_error(&error),
        Err(_) => STATUS_ERROR,
    }
}

unsafe extern "C" fn host_shm_unmap(host_ctx: *mut c_void, region_id: u64) -> c_int {
    if host_ctx.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> c_int {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = match upgrade_runtime(ctx) {
            Ok(runtime) => runtime,
            Err(error) => return status_for_core_error(&error),
        };
        if runtime.unmap_region(region_id) {
            STATUS_OK
        } else {
            STATUS_NOT_FOUND
        }
    }));
    result.unwrap_or(STATUS_ERROR)
}

unsafe extern "C" fn host_invoke_async(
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

unsafe extern "C" fn host_task_await(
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

unsafe extern "C" fn host_task_status(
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

unsafe extern "C" fn host_task_cancel(host_ctx: *mut c_void, task_id: u64) -> c_int {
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

unsafe extern "C" fn host_invoke_stream(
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

unsafe extern "C" fn host_stream_next(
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

unsafe extern "C" fn host_stream_cancel(host_ctx: *mut c_void, stream_id: u64) -> c_int {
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
