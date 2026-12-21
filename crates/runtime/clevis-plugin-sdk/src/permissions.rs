use super::*;

impl HostContext {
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
}
