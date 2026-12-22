use super::*;

impl HostContext {
    /// Identity of the caller of the current plugin invocation. During plugin
    /// construction this falls back to the plugin's own identity.
    pub fn caller_id(&self) -> Result<String, RpcError> {
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.caller_id)(self.host_ctx, ptr, cap, len)
        })?;
        String::from_utf8(bytes).map_err(|e| RpcError::new("DECODE", e.to_string()))
    }

    /// Effective mount path of the caller of the current invocation, when the
    /// caller is a mounted plugin; internal identities have no mount.
    pub fn caller_mount(&self) -> Result<Option<String>, RpcError> {
        let result = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.caller_mount)(self.host_ctx, ptr, cap, len)
        });
        match result {
            Ok(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|error| RpcError::new("DECODE", error.to_string())),
            Err(error) if error.code == "NOT_FOUND" => Ok(None),
            Err(error) => Err(error),
        }
    }
}
