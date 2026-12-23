use super::*;

impl HostContext {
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
        // Side-effecting invokes must not be replayed merely because the
        // caller's initial response buffer was too small; protocol responses
        // (UI contributions with inline media) can be hundreds of KiB.
        let mut response_bytes = Vec::with_capacity(512 * 1024);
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
}
