pub use clevis_abi;
pub use clevis_rpc;

use clevis_abi::{
    HostApi, STATUS_BUFFER_TOO_SMALL, STATUS_CANCELLED, STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED,
    STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_TIMEOUT, STATUS_UNAVAILABLE,
};
use clevis_rpc::{
    decode_response, encode_request, PermissionRequest, PermissionStore, ReloadReport,
    ReloadRequest, RpcError, RpcRequest, RpcResponse, RuntimeStatus, StreamHandle, TaskHandle,
    RPC_VERSION,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

/// Internal helper used by the export macro to avoid requiring plugin crates
/// to depend on bincode directly.
#[doc(hidden)]
pub fn __clevis_encode_bincode<T: clevis_rpc::serde::Serialize>(value: &T) -> Vec<u8> {
    bincode::serialize(value).unwrap_or_default()
}

pub trait Plugin {
    const INTERFACE_HASH: u64 = 0;
    const STATE_SCHEMA: u32 = 1;
    const CAPABILITIES: u64 = clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError>
    where
        Self: Sized;
    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError>;

    fn health(&mut self) -> Result<(), RpcError> {
        Ok(())
    }

    fn deactivate(&mut self) {}

    fn stream(&mut self, _request: RpcRequest) -> Result<Vec<Vec<u8>>, RpcError> {
        Err(RpcError::new(
            "NOT_SUPPORTED",
            "plugin does not implement streaming RPC",
        ))
    }

    fn migrate_state(
        &mut self,
        _from_schema: u32,
        _to_schema: u32,
        _snapshot: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        Err(RpcError::new(
            "NOT_SUPPORTED",
            "plugin does not implement state migration",
        ))
    }
}

pub struct HostContext {
    host_api: HostApi,
    host_ctx: *mut c_void,
    next_id: AtomicU64,
}

impl HostContext {
    pub fn new(host_api: HostApi, host_ctx: *mut c_void) -> Self {
        Self {
            host_api,
            host_ctx,
            next_id: AtomicU64::new(1),
        }
    }

    pub fn abi_version(&self) -> u32 {
        self.host_api.abi_version
    }

    fn host_api(&self) -> HostApi {
        self.host_api
    }

    fn host_ctx(&self) -> *mut c_void {
        self.host_ctx
    }

    pub fn invoke(
        &self,
        service: impl Into<String>,
        method: impl Into<String>,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>, RpcError> {
        let request = RpcRequest {
            version: RPC_VERSION,
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            service: service.into(),
            method: method.into(),
            payload,
        };
        let request_bytes =
            encode_request(&request).map_err(|e| RpcError::new("ENCODE", e.to_string()))?;
        let mut response_bytes = Vec::with_capacity(4096);
        for _ in 0..4 {
            let mut response_len = 0usize;
            let status = unsafe {
                (self.host_api.invoke)(
                    self.host_ctx,
                    request_bytes.as_ptr(),
                    request_bytes.len(),
                    response_bytes.as_mut_ptr(),
                    response_bytes.capacity(),
                    &mut response_len,
                )
            };
            match status {
                STATUS_OK => {
                    if response_len > response_bytes.capacity() {
                        return Err(RpcError::new("HOST_ERROR", "invalid response length"));
                    }
                    unsafe {
                        response_bytes.set_len(response_len);
                    }
                    let response = decode_response(&response_bytes)
                        .map_err(|e| RpcError::new("DECODE", e.to_string()))?;
                    if response.id != request.id {
                        return Err(RpcError::new("ID_MISMATCH", "response id mismatch"));
                    }
                    return if response.ok {
                        Ok(response.payload)
                    } else {
                        Err(response
                            .error
                            .unwrap_or_else(|| RpcError::new("REMOTE", "remote error")))
                    };
                }
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = response_len.max(response_bytes.capacity() * 2).max(4096);
                    response_bytes.reserve(new_cap.saturating_sub(response_bytes.len()));
                }
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new("PERMISSION_DENIED", "permission denied"));
                }
                STATUS_NOT_FOUND => return Err(RpcError::new("NOT_FOUND", "service not found")),
                _ => return Err(RpcError::new("HOST_ERROR", "host invoke failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "response buffer retry limit exceeded",
        ))
    }

    pub fn invoke_async(
        &self,
        service: impl Into<String>,
        method: impl Into<String>,
        payload: Vec<u8>,
    ) -> Result<TaskHandle, RpcError> {
        let request = RpcRequest {
            version: RPC_VERSION,
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            service: service.into(),
            method: method.into(),
            payload,
        };
        let request_bytes =
            encode_request(&request).map_err(|e| RpcError::new("ENCODE", e.to_string()))?;
        let mut task_id = 0u64;
        let status = unsafe {
            (self.host_api.invoke_async)(
                self.host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                &mut task_id,
            )
        };
        match status {
            STATUS_OK => Ok(task_id),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            STATUS_NOT_FOUND => Err(RpcError::new("NOT_FOUND", "service not found")),
            _ => Err(RpcError::new("HOST_ERROR", "host invoke_async failed")),
        }
    }

    pub fn await_task(&self, task_id: TaskHandle) -> Result<Vec<u8>, RpcError> {
        let response_bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.task_await)(self.host_ctx, task_id, ptr, cap, len)
        })?;
        let response: RpcResponse = bincode::deserialize(&response_bytes)
            .map_err(|e| RpcError::new("DECODE", e.to_string()))?;
        if response.ok {
            Ok(response.payload)
        } else {
            Err(response
                .error
                .unwrap_or_else(|| RpcError::new("REMOTE", "task failed")))
        }
    }

    pub fn task_state(&self, task_id: TaskHandle) -> Result<u32, RpcError> {
        let mut state = 0u32;
        let status =
            unsafe { (self.host_api.task_status)(self.host_ctx, task_id, &mut state as *mut u32) };
        match status {
            STATUS_OK => Ok(state),
            STATUS_NOT_FOUND => Err(RpcError::new("NOT_FOUND", "task not found")),
            _ => Err(RpcError::new("HOST_ERROR", "host task_status failed")),
        }
    }

    pub fn cancel_task(&self, task_id: TaskHandle) -> Result<bool, RpcError> {
        let status = unsafe { (self.host_api.task_cancel)(self.host_ctx, task_id) };
        match status {
            STATUS_OK => Ok(true),
            STATUS_NOT_FOUND => Ok(false),
            _ => Err(RpcError::new("HOST_ERROR", "host task_cancel failed")),
        }
    }

    pub fn invoke_stream(
        &self,
        service: impl Into<String>,
        method: impl Into<String>,
        payload: Vec<u8>,
    ) -> Result<StreamHandle, RpcError> {
        let request = RpcRequest {
            version: RPC_VERSION,
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            service: service.into(),
            method: method.into(),
            payload,
        };
        let request_bytes =
            encode_request(&request).map_err(|e| RpcError::new("ENCODE", e.to_string()))?;
        let mut stream_id = 0u64;
        let status = unsafe {
            (self.host_api.invoke_stream)(
                self.host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                &mut stream_id,
            )
        };
        match status {
            STATUS_OK => Ok(stream_id),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            STATUS_NOT_FOUND => Err(RpcError::new("NOT_FOUND", "service not found")),
            STATUS_NOT_SUPPORTED => Err(RpcError::new("NOT_SUPPORTED", "stream not supported")),
            _ => Err(RpcError::new("HOST_ERROR", "host invoke_stream failed")),
        }
    }

    pub fn stream_next(&self, stream_id: StreamHandle) -> Result<Option<Vec<u8>>, RpcError> {
        let mut chunk = Vec::with_capacity(4096);
        for _ in 0..4 {
            let mut len = 0usize;
            let status = unsafe {
                (self.host_api.stream_next)(
                    self.host_ctx,
                    stream_id,
                    chunk.as_mut_ptr(),
                    chunk.capacity(),
                    &mut len,
                )
            };
            match status {
                STATUS_OK => {
                    if len > chunk.capacity() {
                        return Err(RpcError::new("HOST_ERROR", "invalid stream chunk length"));
                    }
                    unsafe {
                        chunk.set_len(len);
                    }
                    return Ok(Some(chunk));
                }
                STATUS_NOT_FOUND => return Ok(None),
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = len.max(chunk.capacity() * 2).max(4096);
                    chunk.reserve(new_cap.saturating_sub(chunk.len()));
                }
                STATUS_CANCELLED => return Err(RpcError::new("CANCELLED", "stream cancelled")),
                _ => return Err(RpcError::new("HOST_ERROR", "host stream_next failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "stream chunk buffer retry limit exceeded",
        ))
    }

    pub fn cancel_stream(&self, stream_id: StreamHandle) -> Result<bool, RpcError> {
        let status = unsafe { (self.host_api.stream_cancel)(self.host_ctx, stream_id) };
        match status {
            STATUS_OK => Ok(true),
            STATUS_NOT_FOUND => Ok(false),
            _ => Err(RpcError::new("HOST_ERROR", "host stream_cancel failed")),
        }
    }

    pub fn event_publish(&self, topic: &str, payload: &[u8]) -> Result<(), RpcError> {
        let status = unsafe {
            (self.host_api.event_publish)(
                self.host_ctx,
                topic.as_ptr(),
                topic.len(),
                payload.as_ptr(),
                payload.len(),
            )
        };
        match status {
            STATUS_OK => Ok(()),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            STATUS_NOT_SUPPORTED => Err(RpcError::new("NOT_SUPPORTED", "events not supported")),
            _ => Err(RpcError::new("HOST_ERROR", "host event_publish failed")),
        }
    }

    pub fn event_subscribe(&self, topic: &str) -> Result<u64, RpcError> {
        let mut subscription_id = 0u64;
        let status = unsafe {
            (self.host_api.event_subscribe)(
                self.host_ctx,
                topic.as_ptr(),
                topic.len(),
                &mut subscription_id,
            )
        };
        match status {
            STATUS_OK => Ok(subscription_id),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            _ => Err(RpcError::new("HOST_ERROR", "host event_subscribe failed")),
        }
    }

    pub fn event_poll(
        &self,
        subscription_id: u64,
        timeout_ms: u64,
    ) -> Result<Option<Vec<u8>>, RpcError> {
        let mut value = Vec::with_capacity(1024);
        for _ in 0..4 {
            let mut len = 0usize;
            let status = unsafe {
                (self.host_api.event_poll)(
                    self.host_ctx,
                    subscription_id,
                    timeout_ms,
                    value.as_mut_ptr(),
                    value.capacity(),
                    &mut len,
                )
            };
            match status {
                STATUS_OK => {
                    if len > value.capacity() {
                        return Err(RpcError::new("HOST_ERROR", "invalid event length"));
                    }
                    unsafe {
                        value.set_len(len);
                    }
                    return Ok(Some(value));
                }
                STATUS_NOT_FOUND | STATUS_TIMEOUT => return Ok(None),
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = len.max(value.capacity() * 2).max(1024);
                    value.reserve(new_cap.saturating_sub(value.len()));
                }
                STATUS_CANCELLED => return Err(RpcError::new("CANCELLED", "subscription closed")),
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
                }
                _ => return Err(RpcError::new("HOST_ERROR", "host event_poll failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "event poll buffer retry limit exceeded",
        ))
    }

    pub fn event_unsubscribe(&self, subscription_id: u64) -> Result<bool, RpcError> {
        let status = unsafe { (self.host_api.event_unsubscribe)(self.host_ctx, subscription_id) };
        match status {
            STATUS_OK => Ok(true),
            STATUS_NOT_FOUND => Ok(false),
            _ => Err(RpcError::new("HOST_ERROR", "host event_unsubscribe failed")),
        }
    }

    pub fn shm_create(&self, size: usize) -> Result<u64, RpcError> {
        let mut region_id = 0u64;
        let status = unsafe { (self.host_api.shm_create)(self.host_ctx, size, &mut region_id) };
        match status {
            STATUS_OK => Ok(region_id),
            STATUS_NOT_SUPPORTED => Err(RpcError::new("NOT_SUPPORTED", "shm not supported")),
            _ => Err(RpcError::new("HOST_ERROR", "host shm_create failed")),
        }
    }

    pub fn shm_map(&self, region_id: u64) -> Result<SharedMapping<'_>, RpcError> {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0usize;
        let status =
            unsafe { (self.host_api.shm_map)(self.host_ctx, region_id, &mut ptr, &mut len) };
        match status {
            STATUS_OK => Ok(SharedMapping {
                host: self,
                region_id,
                ptr,
                len,
                mapped: true,
            }),
            STATUS_NOT_FOUND => Err(RpcError::new("NOT_FOUND", "shared region not found")),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            _ => Err(RpcError::new("HOST_ERROR", "host shm_map failed")),
        }
    }

    pub fn shm_unmap(&self, region_id: u64) -> Result<bool, RpcError> {
        let status = unsafe { (self.host_api.shm_unmap)(self.host_ctx, region_id) };
        match status {
            STATUS_OK => Ok(true),
            STATUS_NOT_FOUND => Ok(false),
            _ => Err(RpcError::new("HOST_ERROR", "host shm_unmap failed")),
        }
    }

    pub fn reload(&self, request: ReloadRequest) -> Result<ReloadReport, RpcError> {
        let request_bytes =
            bincode::serialize(&request).map_err(|e| RpcError::new("ENCODE", e.to_string()))?;
        let mut response_bytes = Vec::with_capacity(4096);
        for _ in 0..4 {
            let mut response_len = 0usize;
            let status = unsafe {
                (self.host_api.reload)(
                    self.host_ctx,
                    request_bytes.as_ptr(),
                    request_bytes.len(),
                    response_bytes.as_mut_ptr(),
                    response_bytes.capacity(),
                    &mut response_len,
                )
            };
            match status {
                STATUS_OK => {
                    unsafe {
                        response_bytes.set_len(response_len);
                    }
                    return bincode::deserialize(&response_bytes)
                        .map_err(|e| RpcError::new("DECODE", e.to_string()));
                }
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = response_len.max(response_bytes.capacity() * 2).max(4096);
                    response_bytes.reserve(new_cap.saturating_sub(response_bytes.len()));
                }
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new("PERMISSION_DENIED", "permission denied"));
                }
                _ => return Err(RpcError::new("HOST_ERROR", "host reload failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "reload response retry limit exceeded",
        ))
    }

    pub fn status(&self) -> Result<RuntimeStatus, RpcError> {
        let mut response_bytes = Vec::with_capacity(4096);
        for _ in 0..4 {
            let mut response_len = 0usize;
            let status = unsafe {
                (self.host_api.status)(
                    self.host_ctx,
                    response_bytes.as_mut_ptr(),
                    response_bytes.capacity(),
                    &mut response_len,
                )
            };
            match status {
                STATUS_OK => {
                    unsafe {
                        response_bytes.set_len(response_len);
                    }
                    return bincode::deserialize(&response_bytes)
                        .map_err(|e| RpcError::new("DECODE", e.to_string()));
                }
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = response_len.max(response_bytes.capacity() * 2).max(4096);
                    response_bytes.reserve(new_cap.saturating_sub(response_bytes.len()));
                }
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new("PERMISSION_DENIED", "permission denied"));
                }
                _ => return Err(RpcError::new("HOST_ERROR", "host status failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "status response retry limit exceeded",
        ))
    }

    fn call_with_buffer<F>(&self, mut call: F) -> Result<Vec<u8>, RpcError>
    where
        F: FnMut(*mut u8, usize, *mut usize) -> i32,
    {
        let mut response_bytes = Vec::with_capacity(4096);
        for _ in 0..4 {
            let mut response_len = 0usize;
            let status = call(
                response_bytes.as_mut_ptr(),
                response_bytes.capacity(),
                &mut response_len,
            );
            match status {
                STATUS_OK => {
                    if response_len > response_bytes.capacity() {
                        return Err(RpcError::new("HOST_ERROR", "invalid response length"));
                    }
                    unsafe {
                        response_bytes.set_len(response_len);
                    }
                    return Ok(response_bytes);
                }
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = response_len.max(response_bytes.capacity() * 2).max(4096);
                    response_bytes.reserve(new_cap.saturating_sub(response_bytes.len()));
                }
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new("PERMISSION_DENIED", "permission denied"));
                }
                STATUS_NOT_FOUND => return Err(RpcError::new("NOT_FOUND", "not found")),
                _ => return Err(RpcError::new("HOST_ERROR", "host call failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "response buffer retry limit exceeded",
        ))
    }

    pub fn grant(&self, plugin_id: &str, service: &str) -> Result<(), RpcError> {
        let request = PermissionRequest {
            plugin_id: plugin_id.to_string(),
            service: service.to_string(),
        };
        let request_bytes =
            bincode::serialize(&request).map_err(|e| RpcError::new("ENCODE", e.to_string()))?;
        let host_api = self.host_api;
        let host_ctx = self.host_ctx;
        self.call_with_buffer(|ptr, cap, len| unsafe {
            (host_api.grant)(
                host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        Ok(())
    }

    pub fn revoke(&self, plugin_id: &str, service: &str) -> Result<bool, RpcError> {
        let request = PermissionRequest {
            plugin_id: plugin_id.to_string(),
            service: service.to_string(),
        };
        let request_bytes =
            bincode::serialize(&request).map_err(|e| RpcError::new("ENCODE", e.to_string()))?;
        let host_api = self.host_api;
        let host_ctx = self.host_ctx;
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (host_api.revoke)(
                host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        bincode::deserialize(&bytes).map_err(|e| RpcError::new("DECODE", e.to_string()))
    }

    pub fn permissions(&self) -> Result<PermissionStore, RpcError> {
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.permissions)(self.host_ctx, ptr, cap, len)
        })?;
        bincode::deserialize(&bytes).map_err(|e| RpcError::new("DECODE", e.to_string()))
    }

    pub fn plugin_mounts(&self) -> Result<HashMap<String, String>, RpcError> {
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.plugin_mounts)(self.host_ctx, ptr, cap, len)
        })?;
        bincode::deserialize(&bytes).map_err(|e| RpcError::new("DECODE", e.to_string()))
    }

    pub fn state_get(&self, key: &str) -> Result<Option<Vec<u8>>, RpcError> {
        let key_bytes = key.as_bytes();
        let mut value = Vec::with_capacity(1024);
        for _ in 0..4 {
            let mut value_len = 0usize;
            let status = unsafe {
                (self.host_api.state_get)(
                    self.host_ctx,
                    key_bytes.as_ptr(),
                    key_bytes.len(),
                    value.as_mut_ptr(),
                    value.capacity(),
                    &mut value_len,
                )
            };
            match status {
                STATUS_OK => {
                    if value_len > value.capacity() {
                        return Err(RpcError::new("HOST_ERROR", "invalid state length"));
                    }
                    unsafe {
                        value.set_len(value_len);
                    }
                    return Ok(Some(value));
                }
                STATUS_NOT_FOUND => return Ok(None),
                STATUS_BUFFER_TOO_SMALL => {
                    let new_cap = value_len.max(value.capacity() * 2).max(1024);
                    value.reserve(new_cap.saturating_sub(value.len()));
                }
                STATUS_UNAVAILABLE => {
                    return Err(RpcError::new(
                        "STATE_UNAVAILABLE",
                        "host state store is not configured",
                    ));
                }
                STATUS_PERMISSION_DENIED => {
                    return Err(RpcError::new("PERMISSION_DENIED", "permission denied"));
                }
                _ => return Err(RpcError::new("HOST_ERROR", "host state_get failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "state_get buffer retry limit exceeded",
        ))
    }

    pub fn state_set(&self, key: &str, value: &[u8]) -> Result<(), RpcError> {
        let key_bytes = key.as_bytes();
        let status = unsafe {
            (self.host_api.state_set)(
                self.host_ctx,
                key_bytes.as_ptr(),
                key_bytes.len(),
                value.as_ptr(),
                value.len(),
            )
        };
        match status {
            STATUS_OK => Ok(()),
            STATUS_UNAVAILABLE => Err(RpcError::new(
                "STATE_UNAVAILABLE",
                "host state store is not configured",
            )),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            _ => Err(RpcError::new("HOST_ERROR", "host state_set failed")),
        }
    }

    pub fn state_delete(&self, key: &str) -> Result<bool, RpcError> {
        let key_bytes = key.as_bytes();
        let status = unsafe {
            (self.host_api.state_delete)(self.host_ctx, key_bytes.as_ptr(), key_bytes.len())
        };
        match status {
            STATUS_OK => Ok(true),
            STATUS_NOT_FOUND => Ok(false),
            STATUS_UNAVAILABLE => Err(RpcError::new(
                "STATE_UNAVAILABLE",
                "host state store is not configured",
            )),
            STATUS_PERMISSION_DENIED => {
                Err(RpcError::new("PERMISSION_DENIED", "permission denied"))
            }
            _ => Err(RpcError::new("HOST_ERROR", "host state_delete failed")),
        }
    }
}

pub struct SharedMapping<'a> {
    host: &'a HostContext,
    region_id: u64,
    ptr: *mut u8,
    len: usize,
    mapped: bool,
}

impl SharedMapping<'_> {
    pub fn region_id(&self) -> u64 {
        self.region_id
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        if self.ptr.is_null() || self.len == 0 {
            &mut []
        } else {
            unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }
}

impl Drop for SharedMapping<'_> {
    fn drop(&mut self) {
        if self.mapped {
            let _ =
                unsafe { (self.host.host_api().shm_unmap)(self.host.host_ctx(), self.region_id) };
            self.mapped = false;
        }
    }
}

#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty, $id:literal, $version:literal) => {
        const __CLEVIS_PLUGIN_ID: &[u8] = concat!($id, "\0").as_bytes();
        const __CLEVIS_PLUGIN_VERSION: &[u8] = concat!($version, "\0").as_bytes();

        static __CLEVIS_PLUGIN_DESCRIPTOR: $crate::clevis_abi::PluginDescriptor =
            $crate::clevis_abi::PluginDescriptor {
                descriptor_size: $crate::clevis_abi::PluginDescriptor::SIZE as u32,
                abi_version: $crate::clevis_abi::ABI_VERSION,
                interface_hash: <$plugin as $crate::Plugin>::INTERFACE_HASH,
                api_min: 1,
                api_max: $crate::clevis_abi::HOST_API_VERSION,
                capabilities: <$plugin as $crate::Plugin>::CAPABILITIES,
                plugin_id_ptr: __CLEVIS_PLUGIN_ID.as_ptr(),
                plugin_id_len: __CLEVIS_PLUGIN_ID.len() - 1,
                version_ptr: __CLEVIS_PLUGIN_VERSION.as_ptr(),
                version_len: __CLEVIS_PLUGIN_VERSION.len() - 1,
                artifact_hash: [0u8; 32],
                state_schema_version: <$plugin as $crate::Plugin>::STATE_SCHEMA,
                reserved: 0,
            };

        #[no_mangle]
        pub extern "C" fn clevis_plugin_descriptor() -> *const $crate::clevis_abi::PluginDescriptor
        {
            &__CLEVIS_PLUGIN_DESCRIPTOR
        }

        #[no_mangle]
        pub extern "C" fn clevis_plugin_entry() -> $crate::clevis_abi::PluginApi {
            $crate::clevis_abi::PluginApi {
                abi_version: $crate::clevis_abi::ABI_VERSION,
                create: __clevis_create,
                invoke: __clevis_invoke,
                health: __clevis_health,
                deactivate: __clevis_deactivate,
                destroy: __clevis_destroy,
                stream: __clevis_stream,
                migrate_state: __clevis_migrate_state,
            }
        }

        unsafe extern "C" fn __clevis_create(
            host_api: *const $crate::clevis_abi::HostApi,
            host_ctx: *mut core::ffi::c_void,
            config_ptr: *const u8,
            config_len: usize,
        ) -> *mut core::ffi::c_void {
            if host_api.is_null() || (config_len > 0 && config_ptr.is_null()) {
                return core::ptr::null_mut();
            }
            let result = std::panic::catch_unwind(|| {
                let host_api = *host_api;
                if host_api.abi_version != $crate::clevis_abi::ABI_VERSION {
                    return core::ptr::null_mut();
                }
                let host = $crate::HostContext::new(host_api, host_ctx);
                let config = if config_len == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(config_ptr, config_len)
                };
                match <$plugin as $crate::Plugin>::new(host, config) {
                    Ok(plugin) => Box::into_raw(Box::new(plugin)).cast::<core::ffi::c_void>(),
                    Err(_) => core::ptr::null_mut(),
                }
            });
            result.unwrap_or(core::ptr::null_mut())
        }

        unsafe extern "C" fn __clevis_invoke(
            instance: *mut core::ffi::c_void,
            request_ptr: *const u8,
            request_len: usize,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if instance.is_null()
                || response_len.is_null()
                || (request_len > 0 && request_ptr.is_null())
            {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let request_bytes = if request_len == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(request_ptr, request_len)
                };
                let request = $crate::clevis_rpc::decode_request(request_bytes)
                    .map_err(|e| $crate::clevis_rpc::RpcError::new("DECODE", e.to_string()))?;
                let plugin = &mut *(instance as *mut $plugin);
                let response = match plugin.invoke(request.clone()) {
                    Ok(payload) => $crate::clevis_rpc::RpcResponse {
                        version: $crate::clevis_rpc::RPC_VERSION,
                        id: request.id,
                        ok: true,
                        payload,
                        error: None,
                    },
                    Err(error) => $crate::clevis_rpc::RpcResponse {
                        version: $crate::clevis_rpc::RPC_VERSION,
                        id: request.id,
                        ok: false,
                        payload: Vec::new(),
                        error: Some(error),
                    },
                };
                $crate::clevis_rpc::encode_response(&response)
                    .map_err(|e| $crate::clevis_rpc::RpcError::new("ENCODE", e.to_string()))
            });
            let result = match result {
                Ok(result) => result,
                Err(_) => Err($crate::clevis_rpc::RpcError::new(
                    "PANIC",
                    "plugin panicked",
                )),
            };
            __clevis_write_response(result, response_ptr, response_cap, response_len)
        }

        unsafe extern "C" fn __clevis_health(instance: *mut core::ffi::c_void) -> core::ffi::c_int {
            if instance.is_null() {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let plugin = &mut *(instance as *mut $plugin);
                plugin.health()
            });
            match result {
                Ok(Ok(())) => $crate::clevis_abi::STATUS_OK,
                _ => $crate::clevis_abi::STATUS_ERROR,
            }
        }

        unsafe extern "C" fn __clevis_deactivate(instance: *mut core::ffi::c_void) {
            if instance.is_null() {
                return;
            }
            let _ = std::panic::catch_unwind(|| {
                let plugin = &mut *(instance as *mut $plugin);
                plugin.deactivate();
            });
        }

        unsafe extern "C" fn __clevis_destroy(instance: *mut core::ffi::c_void) {
            if !instance.is_null() {
                let _ = std::panic::catch_unwind(|| {
                    drop(Box::from_raw(instance as *mut $plugin));
                });
            }
        }

        unsafe extern "C" fn __clevis_stream(
            instance: *mut core::ffi::c_void,
            request_ptr: *const u8,
            request_len: usize,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if instance.is_null()
                || response_len.is_null()
                || (request_len > 0 && request_ptr.is_null())
            {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let request_bytes = if request_len == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(request_ptr, request_len)
                };
                let request = $crate::clevis_rpc::decode_request(request_bytes)
                    .map_err(|e| $crate::clevis_rpc::RpcError::new("DECODE", e.to_string()))?;
                let plugin = &mut *(instance as *mut $plugin);
                plugin.stream(request)
            });
            let result = match result {
                Ok(result) => result,
                Err(_) => Err($crate::clevis_rpc::RpcError::new(
                    "PANIC",
                    "plugin stream panicked",
                )),
            };
            let bytes = $crate::__clevis_encode_bincode(&result);
            __clevis_write_bytes(&bytes, response_ptr, response_cap, response_len)
        }

        unsafe extern "C" fn __clevis_migrate_state(
            instance: *mut core::ffi::c_void,
            from_schema: u32,
            to_schema: u32,
            input_ptr: *const u8,
            input_len: usize,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if instance.is_null()
                || response_len.is_null()
                || (input_len > 0 && input_ptr.is_null())
            {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let input = if input_len == 0 {
                    &[][..]
                } else {
                    std::slice::from_raw_parts(input_ptr, input_len)
                };
                let plugin = &mut *(instance as *mut $plugin);
                plugin.migrate_state(from_schema, to_schema, input)
            });
            let result = match result {
                Ok(result) => result,
                Err(_) => Err($crate::clevis_rpc::RpcError::new(
                    "PANIC",
                    "plugin migrate_state panicked",
                )),
            };
            let bytes = $crate::__clevis_encode_bincode(&result);
            __clevis_write_bytes(&bytes, response_ptr, response_cap, response_len)
        }

        unsafe fn __clevis_write_response(
            result: Result<Vec<u8>, $crate::clevis_rpc::RpcError>,
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            let bytes = match result {
                Ok(bytes) => bytes,
                Err(error) => {
                    let response = $crate::clevis_rpc::RpcResponse {
                        version: $crate::clevis_rpc::RPC_VERSION,
                        id: 0,
                        ok: false,
                        payload: Vec::new(),
                        error: Some(error),
                    };
                    $crate::clevis_rpc::encode_response(&response).unwrap_or_default()
                }
            };
            __clevis_write_bytes(&bytes, response_ptr, response_cap, response_len)
        }

        unsafe fn __clevis_write_bytes(
            bytes: &[u8],
            response_ptr: *mut u8,
            response_cap: usize,
            response_len: *mut usize,
        ) -> core::ffi::c_int {
            if bytes.len() > response_cap {
                *response_len = bytes.len();
                return $crate::clevis_abi::STATUS_BUFFER_TOO_SMALL;
            }
            if !response_ptr.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), response_ptr, bytes.len());
            }
            *response_len = bytes.len();
            $crate::clevis_abi::STATUS_OK
        }
    };
}
