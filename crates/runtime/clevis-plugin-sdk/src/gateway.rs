use super::*;
use clevis_rpc::{GatewayAuditRequest, GatewayInvokeRequest, InterfaceCatalogEntry};

impl HostContext {
    pub fn interfaces_list(&self) -> Result<Vec<InterfaceCatalogEntry>, RpcError> {
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.interfaces_list)(self.host_ctx, ptr, cap, len)
        })?;
        bincode::deserialize(&bytes).map_err(|error| RpcError::new("DECODE", error.to_string()))
    }

    pub fn gateway_invoke(
        &self,
        service: &str,
        method: &str,
        payload: Vec<u8>,
        timeout_ms: u64,
        version: Option<u32>,
    ) -> Result<Vec<u8>, RpcError> {
        let request = GatewayInvokeRequest {
            service: service.to_string(),
            method: method.to_string(),
            payload,
            timeout_ms,
            version,
        };
        let request_bytes = bincode::serialize(&request)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        let bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.gateway_invoke)(
                self.host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        let response =
            decode_response(&bytes).map_err(|error| RpcError::new("DECODE", error.to_string()))?;
        if response.ok {
            Ok(response.payload)
        } else {
            Err(response
                .error
                .unwrap_or_else(|| RpcError::new("REMOTE", "gateway invoke failed")))
        }
    }

    pub fn gateway_audit(
        &self,
        action: &str,
        target: &str,
        outcome: &str,
        detail: &str,
    ) -> Result<(), RpcError> {
        let request = GatewayAuditRequest {
            action: action.to_string(),
            target: target.to_string(),
            outcome: outcome.to_string(),
            detail: detail.to_string(),
        };
        let request_bytes = bincode::serialize(&request)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        let _bytes = self.call_with_buffer(|ptr, cap, len| unsafe {
            (self.host_api.gateway_audit)(
                self.host_ctx,
                request_bytes.as_ptr(),
                request_bytes.len(),
                ptr,
                cap,
                len,
            )
        })?;
        Ok(())
    }
}
