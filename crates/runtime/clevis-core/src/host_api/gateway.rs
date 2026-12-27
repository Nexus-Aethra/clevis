use super::*;
use crate::invocation::current_invocation_caller;
use clevis_rpc::{
    encode_typed, AuditAppendRequest, GatewayAuditRequest, GatewayInvokeRequest, GATEWAY_PLUGIN_ID,
    GATEWAY_SERVICE_PATH,
};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_AUDIT_FIELD_CHARS: usize = 512;
const GATEWAY_AUDIT_SERVICE: &str = "/system/nexusdb/control";

enum GatewayCallerError {
    StatusDenied,
    PermissionDenied(String),
    PolicyDenied(String),
}

fn gateway_real_caller(ctx: &HostCallContext, runtime: &Runtime) -> Option<String> {
    if ctx.caller_id != GATEWAY_PLUGIN_ID {
        return None;
    }
    if !runtime.is_system_identity(&ctx.caller_id) {
        return None;
    }
    let real_caller = current_invocation_caller()?;
    if real_caller == GATEWAY_PLUGIN_ID {
        return None;
    }
    Some(real_caller)
}

fn gateway_import_declared(runtime: &Runtime, real_caller: &str) -> bool {
    match runtime.declared_imports(real_caller) {
        None => true,
        Some(imports) => imports.iter().any(|import| {
            clevis_manifest::normalize_path(import)
                .map(|path| clevis_manifest::is_path_within(&path, GATEWAY_SERVICE_PATH))
                .unwrap_or(false)
        }),
    }
}

fn gateway_authorized_caller(
    ctx: &HostCallContext,
    runtime: &Runtime,
) -> Result<String, GatewayCallerError> {
    let Some(real_caller) = gateway_real_caller(ctx, runtime) else {
        return Err(GatewayCallerError::StatusDenied);
    };
    if !runtime.allows(&real_caller, GATEWAY_SERVICE_PATH) {
        return Err(GatewayCallerError::PermissionDenied(format!(
            "caller {real_caller} is not allowed to call {GATEWAY_SERVICE_PATH}"
        )));
    }
    if !gateway_import_declared(runtime, &real_caller) {
        return Err(GatewayCallerError::PolicyDenied(format!(
            "plugin {real_caller} called {GATEWAY_SERVICE_PATH}, which is missing from its manifest imports"
        )));
    }
    Ok(real_caller)
}

fn gateway_error_bytes(code: &str, message: impl Into<String>) -> Vec<u8> {
    let response = RpcResponse {
        version: RPC_VERSION,
        id: 1,
        ok: false,
        payload: Vec::new(),
        error: Some(RpcError::new(code, message)),
    };
    encode_response(&response).unwrap_or_default()
}

fn sanitize_audit_field(input: &str, empty_target: bool) -> String {
    let sanitized: String = input
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_AUDIT_FIELD_CHARS)
        .collect();
    if empty_target && sanitized.trim().is_empty() {
        "-".to_string()
    } else {
        sanitized
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) unsafe extern "C" fn host_interfaces_list(
    host_ctx: *mut c_void,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() {
        return STATUS_ERROR;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<Vec<u8>, c_int> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx).map_err(|error| status_for_core_error(&error))?;
            if gateway_authorized_caller(ctx, &runtime).is_err() {
                return Err(STATUS_PERMISSION_DENIED);
            }
            let interfaces = runtime.active_interfaces();
            bincode::serialize(&interfaces).map_err(|error| {
                eprintln!("host interfaces_list serialize failed: {error}");
                STATUS_ERROR
            })
        },
    ));
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(status)) => status,
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_gateway_invoke(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let request_bytes = input_bytes(request_ptr, request_len);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<Vec<u8>, c_int> {
            let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
            let runtime = upgrade_runtime(ctx).map_err(|error| status_for_core_error(&error))?;
            let real_caller = match gateway_authorized_caller(ctx, &runtime) {
                Ok(caller) => caller,
                Err(GatewayCallerError::StatusDenied) => return Err(STATUS_PERMISSION_DENIED),
                Err(GatewayCallerError::PermissionDenied(message)) => {
                    return Ok(gateway_error_bytes("PERMISSION_DENIED", message));
                }
                Err(GatewayCallerError::PolicyDenied(message)) => {
                    return Ok(gateway_error_bytes("POLICY_DENIED", message));
                }
            };
            let request: GatewayInvokeRequest = match bincode::deserialize(request_bytes) {
                Ok(request) => request,
                Err(error) => {
                    return Ok(gateway_error_bytes(
                        "BAD_REQUEST",
                        format!("invalid gateway invoke request: {error}"),
                    ));
                }
            };
            let response = match runtime.gateway_invoke_authorized(
                &real_caller,
                &request.service,
                &request.method,
                request.payload,
                request.timeout_ms,
                request.version,
            ) {
                Ok(response) => response,
                Err(error) => RpcResponse {
                    version: RPC_VERSION,
                    id: 1,
                    ok: false,
                    payload: Vec::new(),
                    error: Some(rpc_error_from_core(&error)),
                },
            };
            Ok(encode_response(&response).unwrap_or_default())
        },
    ));
    match result {
        Ok(Ok(bytes)) => unsafe { write_bytes(response_ptr, response_cap, response_len, &bytes) },
        Ok(Err(status)) => status,
        Err(_) => STATUS_ERROR,
    }
}

pub(super) unsafe extern "C" fn host_gateway_audit(
    host_ctx: *mut c_void,
    request_ptr: *const u8,
    request_len: usize,
    response_ptr: *mut u8,
    response_cap: usize,
    response_len: *mut usize,
) -> c_int {
    if host_ctx.is_null() || response_len.is_null() || (request_len > 0 && request_ptr.is_null()) {
        return STATUS_ERROR;
    }
    let request_bytes = input_bytes(request_ptr, request_len);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), c_int> {
        let ctx = unsafe { &*(host_ctx as *const HostCallContext) };
        let runtime = upgrade_runtime(ctx).map_err(|error| status_for_core_error(&error))?;
        let real_caller = match gateway_authorized_caller(ctx, &runtime) {
            Ok(caller) => caller,
            Err(_) => return Err(STATUS_PERMISSION_DENIED),
        };
        let request: GatewayAuditRequest = match bincode::deserialize(request_bytes) {
            Ok(request) => request,
            Err(error) => {
                eprintln!("host gateway_audit decode failed: {error}");
                return Err(STATUS_ERROR);
            }
        };
        if !matches!(
            request.action.as_str(),
            "gateway.discover" | "gateway.describe" | "gateway.invoke"
        ) {
            eprintln!("host gateway_audit rejected action: {}", request.action);
            return Err(STATUS_ERROR);
        }
        if !matches!(request.outcome.as_str(), "ok" | "denied" | "error") {
            eprintln!("host gateway_audit rejected outcome: {}", request.outcome);
            return Err(STATUS_ERROR);
        }
        let audit = AuditAppendRequest {
            timestamp_ms: now_ms(),
            actor: real_caller,
            action: request.action,
            target: sanitize_audit_field(&request.target, true),
            outcome: request.outcome,
            detail: sanitize_audit_field(&request.detail, false),
        };
        let payload = encode_typed(&audit).map_err(|error| {
            eprintln!("host gateway_audit encode failed: {error}");
            STATUS_ERROR
        })?;
        match runtime.invoke(
            "host",
            RpcRequest {
                version: RPC_VERSION,
                id: 1,
                service: GATEWAY_AUDIT_SERVICE.to_string(),
                method: "append_audit".to_string(),
                payload,
            },
        ) {
            Ok(response) if response.ok => Ok(()),
            Ok(response) => {
                eprintln!(
                    "host gateway_audit append failed: {}",
                    response
                        .error
                        .map(|error| error.to_string())
                        .unwrap_or_else(|| "unknown error".into())
                );
                Err(STATUS_ERROR)
            }
            Err(error) => {
                eprintln!("host gateway_audit append failed: {error}");
                Err(STATUS_ERROR)
            }
        }
    }));
    match result {
        Ok(Ok(())) => unsafe { write_bytes(response_ptr, response_cap, response_len, &[]) },
        Ok(Err(status)) => status,
        Err(_) => STATUS_ERROR,
    }
}
