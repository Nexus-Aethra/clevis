use super::routing::*;
use super::*;

const DEFAULT_GATEWAY_TIMEOUT_MS: u64 = 30_000;
const MAX_GATEWAY_TIMEOUT_MS: u64 = 300_000;
const MAX_GATEWAY_PAYLOAD_BYTES: usize = 1_048_576;

fn gateway_error(code: &str, message: impl Into<String>) -> RpcResponse {
    RpcResponse {
        version: RPC_VERSION,
        id: 1,
        ok: false,
        payload: Vec::new(),
        error: Some(RpcError::new(code, message)),
    }
}

impl Runtime {
    pub fn gateway_invoke_authorized(
        self: &Arc<Self>,
        caller_id: &str,
        service: &str,
        method: &str,
        payload: Vec<u8>,
        timeout_ms: u64,
        version: Option<u32>,
    ) -> Result<RpcResponse, CoreError> {
        let Some(target) = normalize_path(service) else {
            return Ok(gateway_error(
                "BAD_REQUEST",
                format!("invalid gateway target path: {service}"),
            ));
        };
        if target == clevis_rpc::GATEWAY_SERVICE_PATH {
            return Ok(gateway_error(
                "PERMISSION_DENIED",
                "gateway cannot invoke itself",
            ));
        }
        if !self.allows(caller_id, &target) {
            return Ok(gateway_error(
                "PERMISSION_DENIED",
                format!("caller {caller_id} is not allowed to invoke {target}"),
            ));
        }
        let snapshot = self.current.load_full();
        let (generation, logical_path) = match resolve_provider(&snapshot, &target) {
            Ok(found) => found,
            Err(CoreError::NotFound(_)) | Err(CoreError::GenerationRetired(_)) => {
                return Ok(gateway_error(
                    "NOT_FOUND",
                    format!("service not found: {target}"),
                ));
            }
            Err(error) => return Err(error),
        };
        drop(snapshot);
        let interfaces = generation.interfaces();
        let Some(entry) = interfaces.iter().find(|entry| {
            entry.logical_path == logical_path
                || (entry.logical_path.is_empty() && entry.path == target)
        }) else {
            return Ok(gateway_error(
                "NOT_FOUND",
                format!("interface not found for {target}"),
            ));
        };
        let Some(method_spec) = entry.methods.iter().find(|spec| spec.name == method) else {
            return Ok(gateway_error(
                "METHOD_NOT_FOUND",
                format!("method {method} not found on {target}"),
            ));
        };
        if method_spec.kind != "rpc" {
            return Ok(gateway_error(
                "UNSUPPORTED",
                format!(
                    "method {method} kind {} is not supported by the gateway",
                    method_spec.kind
                ),
            ));
        }
        if let Some(requested_version) = version {
            if requested_version != entry.version {
                return Ok(gateway_error(
                    "VERSION_MISMATCH",
                    format!(
                        "interface {target} version {} does not match requested {requested_version}",
                        entry.version
                    ),
                ));
            }
        }
        let timeout_ms = if timeout_ms == 0 {
            DEFAULT_GATEWAY_TIMEOUT_MS
        } else {
            timeout_ms
        };
        if timeout_ms > MAX_GATEWAY_TIMEOUT_MS {
            return Ok(gateway_error(
                "BAD_REQUEST",
                format!("gateway timeout {timeout_ms}ms exceeds limit {MAX_GATEWAY_TIMEOUT_MS}ms"),
            ));
        }
        if payload.len() > MAX_GATEWAY_PAYLOAD_BYTES {
            return Ok(gateway_error(
                "PAYLOAD_TOO_LARGE",
                format!(
                    "gateway payload {} bytes exceeds limit {MAX_GATEWAY_PAYLOAD_BYTES} bytes",
                    payload.len()
                ),
            ));
        }
        let request = RpcRequest {
            version: RPC_VERSION,
            id: 1,
            service: target,
            method: method.to_string(),
            payload,
        };
        let runtime = Arc::clone(self);
        let caller = caller_id.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name(format!("clevis-gateway-{caller_id}"))
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    runtime.invoke_gateway_target(&caller, request)
                }));
                let outcome = match result {
                    Ok(outcome) => outcome,
                    Err(_) => Err(CoreError::Plugin("gateway target call panicked".into())),
                };
                let _ = tx.send(outcome);
            });
        if let Err(error) = spawn {
            return Ok(gateway_error(
                "HOST_ERROR",
                format!("spawn gateway target thread: {error}"),
            ));
        }
        match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) => {
                let rpc_error = rpc_error_from_core(&error);
                Ok(gateway_error(&rpc_error.code, rpc_error.message))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                Ok(gateway_error("TIMEOUT", "gateway target call timed out"))
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(gateway_error(
                "HOST_ERROR",
                "gateway target call worker disconnected",
            )),
        }
    }

    pub(crate) fn invoke_gateway_target(
        self: &Arc<Self>,
        caller_id: &str,
        mut request: RpcRequest,
    ) -> Result<RpcResponse, CoreError> {
        validate_request_version(&request)?;
        let requested_service = request.service.clone();
        if !self.allows(caller_id, &requested_service) {
            return Err(CoreError::PermissionDenied {
                caller: caller_id.to_string(),
                service: requested_service,
            });
        }
        let lease = self.acquire(&requested_service)?;
        request.service = lease.logical_path.clone();
        let _caller_scope = crate::host_api::enter_invocation_caller(caller_id);
        lease.generation.invoke(request)
    }
}
