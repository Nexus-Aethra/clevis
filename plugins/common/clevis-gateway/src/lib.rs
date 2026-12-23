#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

mod codec;
mod schema;

use clevis_manifest::{normalize_path, TypeExpr};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{InterfaceCatalogEntry, RpcError, RpcRequest};
use rpc::provides::common_clevis_gateway;
use schema::*;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

const DEFAULT_GATEWAY_TIMEOUT_MS: u64 = 30_000;
const MAX_GATEWAY_TIMEOUT_MS: u64 = 300_000;
const MAX_GATEWAY_PAYLOAD_BYTES: usize = 1_048_576;
const MAX_SERVICE_LEN: usize = 512;
const MAX_METHOD_LEN: usize = 256;
const MAX_QUERY_LEN: usize = 256;

struct GatewayPlugin {
    host: HostContext,
}

impl Plugin for GatewayPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (common_clevis_gateway::PATH, common_clevis_gateway::DISCOVER) => {
                self.handle_discover(&request.payload)
            }
            (common_clevis_gateway::PATH, common_clevis_gateway::DESCRIBE) => {
                self.handle_describe(&request.payload)
            }
            (common_clevis_gateway::PATH, common_clevis_gateway::INVOKE) => {
                self.handle_invoke(&request.payload)
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown gateway method")),
        }
    }
}

impl GatewayPlugin {
    fn audit(&self, action: &str, target: &str, outcome: &str, detail: &str) {
        let _ = self.host.gateway_audit(action, target, outcome, detail);
    }

    fn mount_label(&self) -> String {
        match self.host.caller_mount() {
            Ok(Some(mount)) if !mount.trim().is_empty() => sanitize(&mount, MAX_SERVICE_LEN),
            _ => "-".to_string(),
        }
    }

    fn handle_discover(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let mount = self.mount_label();
        match self.discover(payload) {
            Ok((bytes, count)) => {
                self.audit(
                    "gateway.discover",
                    "*",
                    "ok",
                    &format!("mount={mount} count={count}"),
                );
                Ok(bytes)
            }
            Err(error) => {
                self.audit(
                    "gateway.discover",
                    "*",
                    error_outcome(&error.code),
                    &format!("mount={mount} code={}", error.code),
                );
                Err(error)
            }
        }
    }

    fn discover(&self, payload: &[u8]) -> Result<(Vec<u8>, usize), RpcError> {
        let request: DiscoverRequest = decode_request(payload)?;
        let needle = match request.query {
            None => None,
            Some(query) => {
                let trimmed = query.trim();
                if trimmed.is_empty() || trimmed.chars().count() > MAX_QUERY_LEN {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        "query must be non-empty and at most 256 characters",
                    ));
                }
                Some(trimmed.to_lowercase())
            }
        };
        let catalog = self.host.interfaces_list()?;
        let mut services: Vec<ServiceDescriptor> = catalog
            .iter()
            .filter(|entry| match &needle {
                None => true,
                Some(needle) => entry_matches_query(entry, needle),
            })
            .map(descriptor_for_entry)
            .collect();
        services.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.provider.cmp(&b.provider))
        });
        let count = services.len();
        let response = DiscoverResponse { services };
        let bytes = serde_json::to_vec(&response)
            .map_err(|_| RpcError::new("ENCODE", "failed to encode gateway response"))?;
        Ok((bytes, count))
    }

    fn handle_describe(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let mount = self.mount_label();
        let request: DescribeRequest = match decode_request(payload) {
            Ok(request) => request,
            Err(error) => {
                self.audit(
                    "gateway.describe",
                    "-",
                    error_outcome(&error.code),
                    &format!("mount={mount} code={}", error.code),
                );
                return Err(error);
            }
        };
        let target = describe_target(&request.service, request.method.as_deref());
        match self.describe(request) {
            Ok((bytes, method_count)) => {
                self.audit(
                    "gateway.describe",
                    &target,
                    "ok",
                    &format!("mount={mount} count={method_count}"),
                );
                Ok(bytes)
            }
            Err(error) => {
                self.audit(
                    "gateway.describe",
                    &target,
                    error_outcome(&error.code),
                    &format!("mount={mount} code={}", error.code),
                );
                Err(error)
            }
        }
    }

    fn describe(&self, request: DescribeRequest) -> Result<(Vec<u8>, usize), RpcError> {
        validate_service(&request.service)?;
        if let Some(method) = &request.method {
            validate_method(method)?;
        }
        let normalized = normalize_path(&request.service)
            .ok_or_else(|| RpcError::new("BAD_REQUEST", "invalid service path"))?;
        let catalog = self.host.interfaces_list()?;
        let entry = find_entry(&catalog, &normalized)
            .ok_or_else(|| RpcError::new("NOT_FOUND", "gateway service not found"))?;
        let mut descriptor = descriptor_for_entry(entry);
        descriptor.path = normalized;
        if let Some(method) = &request.method {
            if !descriptor.methods.iter().any(|item| item.name == *method) {
                return Err(RpcError::new(
                    "METHOD_NOT_FOUND",
                    "gateway method not found",
                ));
            }
            descriptor.methods.retain(|item| item.name == *method);
        }
        let method_count = descriptor.methods.len();
        let response = DescribeResponse {
            service: descriptor,
        };
        let bytes = serde_json::to_vec(&response)
            .map_err(|_| RpcError::new("ENCODE", "failed to encode gateway response"))?;
        Ok((bytes, method_count))
    }

    fn handle_invoke(&self, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        let mount = self.mount_label();
        let request: InvokeRequest = match decode_request(payload) {
            Ok(request) => request,
            Err(error) => {
                self.audit(
                    "gateway.invoke",
                    "invoke",
                    error_outcome(&error.code),
                    &format!("mount={mount} code={}", error.code),
                );
                return Err(error);
            }
        };
        let target = invoke_target(&request.service, &request.method);
        match self.invoke_request(request) {
            Ok((bytes, output_bytes)) => {
                self.audit(
                    "gateway.invoke",
                    &target,
                    "ok",
                    &format!("mount={mount} bytes={output_bytes}"),
                );
                Ok(bytes)
            }
            Err(error) => {
                self.audit(
                    "gateway.invoke",
                    &target,
                    error_outcome(&error.code),
                    &format!("mount={mount} code={}", error.code),
                );
                Err(error)
            }
        }
    }

    fn invoke_request(&self, request: InvokeRequest) -> Result<(Vec<u8>, usize), RpcError> {
        validate_service(&request.service)?;
        validate_method(&request.method)?;
        let timeout_ms = request.timeout_ms.unwrap_or(DEFAULT_GATEWAY_TIMEOUT_MS);
        if timeout_ms == 0 || timeout_ms > MAX_GATEWAY_TIMEOUT_MS {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "timeout_ms must be between 1 and 300000",
            ));
        }
        let mut payload = request.payload;
        if payload.is_null() {
            payload = Value::Object(Map::new());
        }
        let payload_json = serde_json::to_vec(&payload)
            .map_err(|_| RpcError::new("BAD_REQUEST", "invalid gateway payload"))?;
        if payload_json.len() > MAX_GATEWAY_PAYLOAD_BYTES {
            return Err(RpcError::new(
                "PAYLOAD_TOO_LARGE",
                "gateway payload exceeds 1048576 bytes",
            ));
        }
        let normalized = normalize_path(&request.service)
            .ok_or_else(|| RpcError::new("BAD_REQUEST", "invalid service path"))?;
        let catalog = self.host.interfaces_list()?;
        let entry = find_entry(&catalog, &normalized)
            .ok_or_else(|| RpcError::new("NOT_FOUND", "gateway service not found"))?;
        let method = entry
            .methods
            .iter()
            .find(|method| method.name == request.method)
            .ok_or_else(|| RpcError::new("METHOD_NOT_FOUND", "gateway method not found"))?;
        if method.kind != "rpc" {
            return Err(RpcError::new(
                "UNSUPPORTED",
                "gateway method kind is not supported",
            ));
        }
        if let Some(version) = request.version {
            if version != entry.version {
                return Err(RpcError::new(
                    "VERSION_MISMATCH",
                    "gateway interface version mismatch",
                ));
            }
        }
        let input_ty = TypeExpr::parse(&method.input)
            .map_err(|_| RpcError::new("INVALID_ARGUMENTS", "invalid gateway method input type"))?;
        let encoded = codec::encode_json(&payload, &input_ty, &entry.types)
            .map_err(|message| RpcError::new("INVALID_ARGUMENTS", message))?;
        if encoded.len() > MAX_GATEWAY_PAYLOAD_BYTES {
            return Err(RpcError::new(
                "PAYLOAD_TOO_LARGE",
                "encoded gateway payload exceeds 1048576 bytes",
            ));
        }
        let output_bytes = self.host.gateway_invoke(
            &normalized,
            &request.method,
            encoded,
            timeout_ms,
            request.version,
        )?;
        let output_ty = TypeExpr::parse(&method.output)
            .map_err(|_| RpcError::new("INVALID_RESPONSE", "invalid gateway method output type"))?;
        let output = codec::decode_binary(&output_bytes, &output_ty, &entry.types)
            .map_err(|message| RpcError::new("INVALID_RESPONSE", message))?;
        let response = InvokeResponse { output };
        let bytes = serde_json::to_vec(&response)
            .map_err(|_| RpcError::new("ENCODE", "failed to encode gateway response"))?;
        Ok((bytes, output_bytes.len()))
    }
}

fn decode_request<T: DeserializeOwned>(payload: &[u8]) -> Result<T, RpcError> {
    let bytes: &[u8] = if payload.is_empty() { b"{}" } else { payload };
    serde_json::from_slice(bytes)
        .map_err(|_| RpcError::new("BAD_REQUEST", "invalid gateway request payload"))
}

fn error_outcome(code: &str) -> &'static str {
    match code {
        "PERMISSION_DENIED" | "POLICY_DENIED" => "denied",
        _ => "error",
    }
}

fn validate_service(service: &str) -> Result<(), RpcError> {
    if service.trim().is_empty() || service.chars().count() > MAX_SERVICE_LEN {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "service must be non-empty and at most 512 characters",
        ));
    }
    Ok(())
}

fn validate_method(method: &str) -> Result<(), RpcError> {
    if method.trim().is_empty() || method.chars().count() > MAX_METHOD_LEN {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "method must be non-empty and at most 256 characters",
        ));
    }
    Ok(())
}

fn find_entry<'a>(
    catalog: &'a [InterfaceCatalogEntry],
    normalized: &str,
) -> Option<&'a InterfaceCatalogEntry> {
    catalog.iter().find(|entry| {
        entry.path == normalized
            || (!entry.logical_path.is_empty() && entry.logical_path == normalized)
    })
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn descriptor_for_entry(entry: &InterfaceCatalogEntry) -> ServiceDescriptor {
    let methods = entry
        .methods
        .iter()
        .map(|method| MethodDescriptor {
            name: method.name.clone(),
            kind: Some(method.kind.clone()),
            description: Some(format!(
                "input: {}; output: {}",
                method.input, method.output
            )),
            input_schema: Some(codec::schema_for_type(&entry.types, &method.input)),
        })
        .collect();
    ServiceDescriptor {
        path: entry.path.clone(),
        version: Some(entry.version),
        description: non_empty(&entry.description),
        provider: non_empty(&entry.provider),
        methods,
    }
}

fn entry_matches_query(entry: &InterfaceCatalogEntry, needle: &str) -> bool {
    let matches = |text: &str| text.to_lowercase().contains(needle);
    if matches(&entry.path) || matches(&entry.provider) || matches(&entry.description) {
        return true;
    }
    entry.methods.iter().any(|method| {
        matches(&method.name)
            || matches(&method.kind)
            || matches(&method.input)
            || matches(&method.output)
            || matches(&format!(
                "input: {}; output: {}",
                method.input, method.output
            ))
    })
}

fn sanitize(input: &str, max_chars: usize) -> String {
    input
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect()
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

fn describe_target(service: &str, method: Option<&str>) -> String {
    let service = truncate_chars(service.trim(), MAX_SERVICE_LEN);
    let base = if service.is_empty() {
        "-".to_string()
    } else {
        service
    };
    match method.map(str::trim).filter(|method| !method.is_empty()) {
        Some(method) => format!("{base}::{}", truncate_chars(method, MAX_METHOD_LEN)),
        None => base,
    }
}

fn invoke_target(service: &str, method: &str) -> String {
    let service = truncate_chars(service.trim(), MAX_SERVICE_LEN);
    let method = truncate_chars(method.trim(), MAX_METHOD_LEN);
    if service.is_empty() && method.is_empty() {
        "invoke".to_string()
    } else {
        format!("{service}::{method}")
    }
}

export_plugin!(GatewayPlugin, "clevis-gateway", "0.1.0");
