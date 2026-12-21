use super::*;

impl HostContext {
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
}
