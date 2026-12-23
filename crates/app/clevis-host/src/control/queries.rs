use super::*;

#[derive(Debug, Deserialize)]
struct AuditListPayload {
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    plugin_id: Option<String>,
    #[serde(default)]
    action: Option<String>,
}

pub(crate) fn default_limit() -> u32 {
    50
}

pub(crate) fn audit_list(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: AuditListPayload = parse_payload(payload)?;
    let events = system
        .control
        .list_audit(request.limit, request.plugin_id, request.action)
        .map_err(|e| format!("list audit: {e}"))?;
    to_json(&json!({"events": events}))
}

#[derive(Debug, Deserialize)]
struct CallPayload {
    service: String,
    method: String,
    #[serde(default)]
    payload: Option<String>,
    #[serde(default)]
    payload_hex: Option<String>,
    #[serde(default = "default_caller")]
    caller: String,
}

pub(crate) fn default_caller() -> String {
    "cli".into()
}

pub(crate) fn call(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: CallPayload = parse_payload(payload)?;
    let bytes = match (request.payload, request.payload_hex) {
        (Some(text), _) => text.into_bytes(),
        (None, Some(hex)) => hex_decode(&hex).map_err(|e| format!("invalid payload hex: {e}"))?,
        (None, None) => Vec::new(),
    };
    let response = system
        .runtime
        .invoke(
            &request.caller,
            RpcRequest {
                version: RPC_VERSION,
                id: 1,
                service: request.service,
                method: request.method,
                payload: bytes,
            },
        )
        .map_err(|error| {
            let rpc_error = clevis_core::rpc_error_from_core(&error);
            format!("{}: {}", rpc_error.code, rpc_error.message)
        })?;
    if !response.ok {
        let error = response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "rpc failed".into());
        return Err(error);
    }
    to_json(&json!({
        "ok": true,
        "bytes": response.payload.len(),
        "payload": String::from_utf8_lossy(&response.payload),
        "payload_hex": hex_encode(&response.payload)
    }))
}

#[derive(Debug, Serialize, Deserialize)]
struct SchemaStatusRequest {}

#[derive(Debug, Serialize, Deserialize)]
struct SchemaStatusResponse {
    current_version: u32,
    latest_version: u32,
    pending: Vec<u32>,
}

pub(crate) fn migrate_status(system: &HostSystem) -> Result<Vec<u8>, String> {
    let schema: SchemaStatusResponse = invoke_typed(
        &system.runtime,
        "host",
        ADMIN_SERVICE,
        "schema",
        &SchemaStatusRequest {},
    )?;
    let status = system.runtime.status().map_err(|e| e.to_string())?;
    let mut plugins = Vec::new();
    let mut ids: Vec<String> = system.plugins.keys().cloned().collect();
    ids.sort();
    for plugin_id in ids {
        let record = &system.plugins[&plugin_id];
        let runtime_schema = status
            .current
            .iter()
            .find(|generation| generation.plugin_id == plugin_id)
            .map(|generation| generation.state_schema)
            .unwrap_or(0);
        plugins.push(json!({
            "plugin_id": plugin_id,
            "record_state_schema": record.state_schema,
            "runtime_state_schema": runtime_schema
        }));
    }
    to_json(&json!({
        "sql": {
            "current_version": schema.current_version,
            "latest_version": schema.latest_version,
            "pending": schema.pending
        },
        "plugins": plugins
    }))
}

#[derive(Debug, Deserialize)]
struct TrustVerifyPayload {
    plugin_id: String,
}

pub(crate) fn trust_verify(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: TrustVerifyPayload = parse_payload(payload)?;
    let record = system
        .plugins
        .get(&request.plugin_id)
        .ok_or_else(|| format!("plugin not found: {}", request.plugin_id))?;
    let manifest = system
        .manifests
        .get(&request.plugin_id)
        .ok_or_else(|| format!("manifest not loaded for {}", request.plugin_id))?;
    let library =
        crate::system::resolve_plugin_path(&system.config.plugin_dir, &record.library_path);
    let report = verify_library(
        &library,
        manifest,
        &system.trust_store,
        system.config.trust_policy,
        record.trust_class == TRUST_SYSTEM,
    )
    .map_err(|e| e.to_string())?;
    to_json(&json!({
        "plugin_id": request.plugin_id,
        "signed": report.signed,
        "verified": report.verified,
        "signer": report.signer,
        "artifact_hash": report.artifact_hash,
        "interface_hash": report.interface_hash,
        "trust_policy": system.config.trust_policy.as_str(),
        "trust_class": record.trust_class
    }))
}
