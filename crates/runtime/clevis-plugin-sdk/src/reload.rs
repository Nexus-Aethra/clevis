use super::*;

impl HostContext {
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
}
