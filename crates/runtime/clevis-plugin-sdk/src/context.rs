use super::*;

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

    pub(super) fn host_api(&self) -> HostApi {
        self.host_api
    }

    pub(super) fn host_ctx(&self) -> *mut c_void {
        self.host_ctx
    }

    /// Raw host API handle for bridge plugins that must issue host calls from
    /// their own server threads. The pointer stays valid for the lifetime of
    /// the plugin instance that owns this context.
    pub fn raw_handle(&self) -> (HostApi, *mut c_void) {
        (self.host_api, self.host_ctx)
    }

    /// Executes a protocol-specific bridge host call through HostApi v11.
    /// The request/response payloads are owned by `clevis-bridge-protocol`.
    pub fn bridge_call(&self, request: &[u8]) -> Result<Vec<u8>, RpcError> {
        let mut response_bytes = Vec::with_capacity(4096);
        for _ in 0..4 {
            let mut response_len = 0usize;
            let status = unsafe {
                (self.host_api.bridge_call)(
                    self.host_ctx,
                    request.as_ptr(),
                    request.len(),
                    response_bytes.as_mut_ptr(),
                    response_bytes.capacity(),
                    &mut response_len,
                )
            };
            match status {
                STATUS_OK => {
                    if response_len > response_bytes.capacity() {
                        return Err(RpcError::new(
                            "HOST_ERROR",
                            "invalid bridge response length",
                        ));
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
                    return Err(RpcError::new(
                        "PERMISSION_DENIED",
                        "bridge permission denied",
                    ));
                }
                STATUS_NOT_FOUND => {
                    return Err(RpcError::new("NOT_FOUND", "bridge target not found"))
                }
                STATUS_TIMEOUT => return Err(RpcError::new("TIMEOUT", "bridge call timed out")),
                STATUS_CANCELLED => {
                    return Err(RpcError::new("CANCELLED", "bridge call cancelled"))
                }
                _ => return Err(RpcError::new("HOST_ERROR", "host bridge_call failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "bridge_call response buffer retry limit exceeded",
        ))
    }

    pub(super) fn call_with_buffer<F>(&self, mut call: F) -> Result<Vec<u8>, RpcError>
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
                STATUS_NOT_SUPPORTED => {
                    return Err(RpcError::new("NOT_SUPPORTED", "host call not supported"));
                }
                STATUS_UNAVAILABLE => {
                    return Err(RpcError::new("UNAVAILABLE", "host call unavailable"));
                }
                STATUS_CANCELLED => return Err(RpcError::new("CANCELLED", "host call cancelled")),
                STATUS_TIMEOUT => return Err(RpcError::new("TIMEOUT", "host call timed out")),
                _ => return Err(RpcError::new("HOST_ERROR", "host call failed")),
            }
        }
        Err(RpcError::new(
            "BUFFER_LIMIT",
            "response buffer retry limit exceeded",
        ))
    }
}
