pub use clevis_abi;
pub use clevis_rpc;

use clevis_abi::{
    HostApi, STATUS_BUFFER_TOO_SMALL, STATUS_NOT_FOUND, STATUS_OK, STATUS_PERMISSION_DENIED,
    STATUS_UNAVAILABLE,
};
use clevis_rpc::{
    decode_response, encode_request, PermissionRequest, PermissionStore, ReloadReport,
    ReloadRequest, RpcError, RpcRequest, RuntimeStatus, RPC_VERSION,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

pub trait Plugin {
    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError>
    where
        Self: Sized;
    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError>;

    fn health(&mut self) -> Result<(), RpcError> {
        Ok(())
    }

    fn deactivate(&mut self) {}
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

    /// Grants a service permission to a plugin through the host.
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

    /// Revokes a service permission; returns true when a grant was removed.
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

    /// Returns the current effective permission table from the host.
    pub fn permissions(&self) -> Result<PermissionStore, RpcError> {
        let host_api = self.host_api;
        let host_ctx = self.host_ctx;
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (host_api.permissions)(host_ctx, ptr, cap, len)
        })?;
        bincode::deserialize(&bytes).map_err(|e| RpcError::new("DECODE", e.to_string()))
    }

    /// Returns effective plugin mount overrides from the host.
    pub fn plugin_mounts(&self) -> Result<HashMap<String, String>, RpcError> {
        let host_api = self.host_api;
        let host_ctx = self.host_ctx;
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (host_api.plugin_mounts)(host_ctx, ptr, cap, len)
        })?;
        bincode::deserialize(&bytes).map_err(|e| RpcError::new("DECODE", e.to_string()))
    }

    /// Reads a durable state value scoped to this plugin id.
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

    /// Writes a durable state value scoped to this plugin id.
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

    /// Deletes a durable state value; returns false when the key is absent.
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

#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty) => {
        #[no_mangle]
        pub extern "C" fn clevis_plugin_entry() -> $crate::clevis_abi::PluginApi {
            $crate::clevis_abi::PluginApi {
                abi_version: $crate::clevis_abi::ABI_VERSION,
                create: __clevis_create,
                invoke: __clevis_invoke,
                health: __clevis_health,
                deactivate: __clevis_deactivate,
                destroy: __clevis_destroy,
            }
        }

        unsafe extern "C" fn __clevis_create(
            host_api: *const $crate::clevis_abi::HostApi,
            host_ctx: *mut core::ffi::c_void,
            config_ptr: *const u8,
            config_len: usize,
        ) -> *mut core::ffi::c_void {
            if host_api.is_null() {
                return core::ptr::null_mut();
            }
            let result = std::panic::catch_unwind(|| {
                let host = $crate::HostContext::new(*host_api, host_ctx);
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
            if instance.is_null() || request_ptr.is_null() || response_len.is_null() {
                return $crate::clevis_abi::STATUS_ERROR;
            }
            let result = std::panic::catch_unwind(|| {
                let request_bytes = std::slice::from_raw_parts(request_ptr, request_len);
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
                drop(Box::from_raw(instance as *mut $plugin));
            }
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
