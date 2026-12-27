use clevis_abi::{
    HostApi, ABI_VERSION, STATUS_BUFFER_TOO_SMALL, STATUS_CANCELLED, STATUS_ERROR,
    STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED, STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_TIMEOUT,
    STATUS_UNAVAILABLE,
};
use clevis_kernel_api::VKernelId;
use clevis_rpc::{decode_request, encode_response, RpcError, RpcRequest, RpcResponse, RPC_VERSION};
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
    /// v-kernel plugins bind their home v-kernel here; kernel-public/internal
    /// plugins keep `None` and must receive a v-kernel from the active scope.
    pub(crate) home_vkernel: Option<VKernelId>,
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
        caller_id: host_caller_id,
        caller_mount: host_caller_mount,
        interfaces_list: host_interfaces_list,
        gateway_invoke: host_gateway_invoke,
        gateway_audit: host_gateway_audit,
        vkernel_id: host_vkernel_id,
        kernel_data_call: host_kernel_data_call,
        kernel_service_call: host_kernel_service_call,
        bridge_call: host_bridge_call,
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

mod async_stream;
mod bridge;
mod caller;
mod events;
mod gateway;
mod invoke;
mod kernel;
mod permissions;
mod shm;
mod state;

// The invocation scope stack in `crate::invocation` is the single source of
// truth for nested caller identities; both host_api entry points and runtime
// code resolve callers through these re-exports.
pub(crate) use crate::invocation::{current_invocation_caller, enter_invocation_caller};
use async_stream::*;
use bridge::*;
use caller::{host_caller_id, host_caller_mount};
use events::*;
use gateway::*;
use invoke::*;
use kernel::{host_kernel_data_call, host_kernel_service_call, host_vkernel_id};
use permissions::*;
use shm::*;
use state::*;
