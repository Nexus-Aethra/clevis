use super::*;

impl HostContext {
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
