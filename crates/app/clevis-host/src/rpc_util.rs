use clevis_core::Runtime;
use clevis_rpc::{RpcRequest, RPC_VERSION};

pub fn invoke(
    runtime: &Runtime,
    caller: &str,
    service: &str,
    method: &str,
    id: u64,
) -> Result<Vec<u8>, String> {
    invoke_payload(runtime, caller, service, method, Vec::new(), id)
}

pub fn invoke_payload(
    runtime: &Runtime,
    caller: &str,
    service: &str,
    method: &str,
    payload: Vec<u8>,
    id: u64,
) -> Result<Vec<u8>, String> {
    let response = runtime
        .invoke(
            caller,
            RpcRequest {
                version: RPC_VERSION,
                id,
                service: service.into(),
                method: method.into(),
                payload,
            },
        )
        .map_err(|e| e.to_string())?;
    if response.ok {
        Ok(response.payload)
    } else {
        Err(response
            .error
            .map(|e| format!("{}: {}", e.code, e.message))
            .unwrap_or_else(|| "rpc failed".into()))
    }
}
