use super::*;
use clevis_abi::STATUS_PERMISSION_DENIED;
use clevis_bridge_protocol::{BridgeHostCall, BridgeHostOp, BridgeHostResult, BRIDGE_PLUGIN_ID};

/// HostApi v11 entry point (field appended on the plugin-bridge branch at v10,
/// merged into the shared v11 tail) used exclusively by the host-controlled
/// `plugin-bridge` system plugin. It replays a worker-hosted plugin's HostApi
/// operations against this runtime under the worker plugin's own identity.
pub(super) unsafe extern "C" fn host_bridge_call(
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
    type Reply = (Vec<u8>, Arc<Runtime>);
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Reply, c_int> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            if ctx.caller_id != BRIDGE_PLUGIN_ID {
                return Err(STATUS_PERMISSION_DENIED);
            }
            let runtime = upgrade_runtime(ctx).map_err(|error| status_for_core_error(&error))?;
            if !runtime.is_system_identity(BRIDGE_PLUGIN_ID) {
                return Err(STATUS_PERMISSION_DENIED);
            }
            let bytes = input_bytes(request_ptr, request_len);
            let call: BridgeHostCall = bincode::deserialize(bytes).map_err(|_| STATUS_ERROR)?;
            if !runtime.validate_bridge_identity(&call.plugin_id, call.generation_id) {
                return Err(STATUS_PERMISSION_DENIED);
            }
            runtime
                .advance_remote_epoch(&call.plugin_id, call.generation_id, call.worker_epoch)
                .map_err(|error| status_for_core_error(&error))?;
            let cached = if call.call_id != 0 {
                runtime.cached_bridge_response(
                    &call.plugin_id,
                    call.generation_id,
                    call.worker_epoch,
                    call.call_id,
                )
            } else {
                None
            };
            let bytes = match cached {
                Some(bytes) => bytes,
                None => {
                    let result = execute_bridge_host_call(&runtime, &call);
                    let bytes = bincode::serialize(&result).map_err(|_| STATUS_ERROR)?;
                    if call.call_id != 0 && bytes.len() > response_cap {
                        runtime.cache_bridge_response(
                            &call.plugin_id,
                            call.generation_id,
                            call.worker_epoch,
                            call.call_id,
                            &bytes,
                        );
                    }
                    bytes
                }
            };
            Ok((bytes, runtime))
        }));
    match result {
        Ok(Ok((bytes, _runtime))) => unsafe {
            write_bytes(response_ptr, response_cap, response_len, &bytes)
        },
        Ok(Err(status)) => status,
        Err(_) => STATUS_ERROR,
    }
}

fn bridge_ok<T: serde::Serialize>(value: &T) -> BridgeHostResult {
    match bincode::serialize(value) {
        Ok(payload) => BridgeHostResult::ok(payload),
        Err(_) => BridgeHostResult::status(STATUS_ERROR),
    }
}

fn bridge_error(error: &CoreError) -> BridgeHostResult {
    BridgeHostResult::status(status_for_core_error(error))
}

fn execute_bridge_host_call(runtime: &Arc<Runtime>, call: &BridgeHostCall) -> BridgeHostResult {
    let plugin_id = call.plugin_id.as_str();
    match &call.op {
        BridgeHostOp::Invoke(request) => match runtime.invoke(plugin_id, request.clone()) {
            Ok(response) => bridge_ok(&response),
            Err(error) => bridge_error(&error),
        },
        BridgeHostOp::InvokeAsync(request) => {
            match runtime.invoke_async(plugin_id, request.clone()) {
                Ok(task_id) => BridgeHostResult::ok(task_id.to_le_bytes().to_vec()),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::TaskAwait { task_id } => match runtime.await_task(plugin_id, *task_id) {
            Ok(response) => bridge_ok(&response),
            Err(error) => bridge_error(&error),
        },
        BridgeHostOp::TaskStatus { task_id } => match runtime.task_status(plugin_id, *task_id) {
            Some(state) => BridgeHostResult::ok(state.as_u32().to_le_bytes().to_vec()),
            None => BridgeHostResult::status(STATUS_NOT_FOUND),
        },
        BridgeHostOp::TaskCancel { task_id } => match runtime.cancel_task(plugin_id, *task_id) {
            Some(_) => BridgeHostResult::status(STATUS_OK),
            None => BridgeHostResult::status(STATUS_NOT_FOUND),
        },
        BridgeHostOp::OpenStream(request) => {
            match runtime.open_stream(plugin_id, request.clone()) {
                Ok(stream_id) => BridgeHostResult::ok(stream_id.to_le_bytes().to_vec()),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::StreamNext { stream_id } => {
            match runtime.peek_stream(plugin_id, *stream_id) {
                Ok(Some(chunk)) => {
                    let _ = runtime.advance_stream(plugin_id, *stream_id);
                    BridgeHostResult::ok(chunk)
                }
                Ok(None) => BridgeHostResult::status(STATUS_NOT_FOUND),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::StreamCancel { stream_id } => {
            match runtime.cancel_stream(plugin_id, *stream_id) {
                Ok(true) => BridgeHostResult::status(STATUS_OK),
                Ok(false) => BridgeHostResult::status(STATUS_NOT_FOUND),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::EventPublish { topic, payload } => {
            match runtime.publish_event(plugin_id, topic, payload) {
                Ok(_) => BridgeHostResult::ok(Vec::new()),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::EventSubscribe { topic } => {
            match runtime.subscribe_event(plugin_id, Some(call.generation_id), topic) {
                Ok(id) => BridgeHostResult::ok(id.to_le_bytes().to_vec()),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::EventPoll {
            subscription_id,
            timeout_ms,
        } => {
            let timeout = Duration::from_millis((*timeout_ms).min(30_000));
            match runtime.peek_event(plugin_id, *subscription_id, timeout) {
                Ok(Some(payload)) => {
                    let _ = runtime.advance_event(plugin_id, *subscription_id);
                    BridgeHostResult::ok(payload)
                }
                Ok(None) => BridgeHostResult::status(STATUS_TIMEOUT),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::EventUnsubscribe { subscription_id } => {
            match runtime.unsubscribe_event(plugin_id, *subscription_id) {
                Ok(true) => BridgeHostResult::status(STATUS_OK),
                Ok(false) => BridgeHostResult::status(STATUS_NOT_FOUND),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::StateGet { key } => {
            let Some(store) = runtime.state_store.as_ref() else {
                return BridgeHostResult::status(STATUS_UNAVAILABLE);
            };
            if key.is_empty() {
                return BridgeHostResult::status(STATUS_ERROR);
            }
            match store.get(&state_key(plugin_id, key)) {
                Ok(Some(bytes)) => BridgeHostResult::ok(bytes),
                Ok(None) => BridgeHostResult::status(STATUS_NOT_FOUND),
                Err(_) => BridgeHostResult::status(STATUS_ERROR),
            }
        }
        BridgeHostOp::StateSet { key, value } => {
            let Some(store) = runtime.state_store.as_ref() else {
                return BridgeHostResult::status(STATUS_UNAVAILABLE);
            };
            if key.is_empty() {
                return BridgeHostResult::status(STATUS_ERROR);
            }
            match store.set(&state_key(plugin_id, key), value) {
                Ok(()) => BridgeHostResult::status(STATUS_OK),
                Err(_) => BridgeHostResult::status(STATUS_ERROR),
            }
        }
        BridgeHostOp::StateDelete { key } => {
            let Some(store) = runtime.state_store.as_ref() else {
                return BridgeHostResult::status(STATUS_UNAVAILABLE);
            };
            if key.is_empty() {
                return BridgeHostResult::status(STATUS_ERROR);
            }
            match store.delete(&state_key(plugin_id, key)) {
                Ok(true) => BridgeHostResult::status(STATUS_OK),
                Ok(false) => BridgeHostResult::status(STATUS_NOT_FOUND),
                Err(_) => BridgeHostResult::status(STATUS_ERROR),
            }
        }
        BridgeHostOp::CallerMount { caller_id } => match runtime.plugin_mounts().get(caller_id) {
            Some(mount) => BridgeHostResult::ok(mount.as_bytes().to_vec()),
            None => BridgeHostResult::status(STATUS_NOT_FOUND),
        },
        BridgeHostOp::Status => {
            if let Err(error) = runtime.authorize_control_read(plugin_id) {
                return bridge_error(&error);
            }
            match runtime.status() {
                Ok(status) => bridge_ok(&status),
                Err(error) => bridge_error(&error),
            }
        }
        BridgeHostOp::Permissions => {
            if let Err(error) = runtime.authorize_control_read(plugin_id) {
                return bridge_error(&error);
            }
            bridge_ok(&runtime.permissions())
        }
        BridgeHostOp::PluginMounts => {
            if let Err(error) = runtime.authorize_control_read(plugin_id) {
                return bridge_error(&error);
            }
            bridge_ok(&runtime.plugin_mounts())
        }
        BridgeHostOp::Reload => bridge_error(&CoreError::NotSupported(
            "host.reload is disabled; use authenticated plugin.reload or plugin.admit".into(),
        )),
        BridgeHostOp::WorkerEpoch => BridgeHostResult::ok(Vec::new()),
    }
}
