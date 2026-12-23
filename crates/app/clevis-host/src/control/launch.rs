use super::*;
use clevis_registry::{
    RegistryEntry, RegistryResolveRequest, RegistryResolveResponse, REGISTRY_SERVICE,
};

#[derive(Debug, Deserialize)]
struct LaunchPayload {
    id: String,
}

pub(crate) fn invoke_launch_entry(
    system: &HostSystem,
    entry: &RegistryEntry,
) -> Result<Vec<u8>, String> {
    validate_launch_entry(entry)?;

    if entry.target_service == "/ui/render/r-gpui" && entry.target_method == "info" {
        let activation = system
            .runtime
            .invoke(
                "cli",
                RpcRequest {
                    version: RPC_VERSION,
                    id: 1,
                    service: "/ui/render/r-gpui".to_string(),
                    method: "activate".to_string(),
                    payload: b"{}".to_vec(),
                },
            )
            .map_err(|error| error.to_string())?;
        if !activation.ok {
            let error = activation
                .error
                .map(|error| format!("{}: {}", error.code, error.message))
                .unwrap_or_else(|| "ui activation failed".to_string());
            return Err(error);
        }
    }

    let response = system
        .runtime
        .invoke(
            "cli",
            RpcRequest {
                version: RPC_VERSION,
                id: 1,
                service: entry.target_service.clone(),
                method: entry.target_method.clone(),
                payload: entry.payload.clone(),
            },
        )
        .map_err(|error| error.to_string())?;
    if !response.ok {
        let error = response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "launch target failed".to_string());
        return Err(error);
    }
    Ok(response.payload)
}

pub(crate) fn launch(system: &HostSystem, actor: &str, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: LaunchPayload = parse_payload(payload)?;
    let id = request.id.trim().to_string();
    if id.is_empty() {
        return Err("launch requires a non-empty registry entry id".to_string());
    }
    let resolved: RegistryResolveResponse = invoke_typed(
        &system.runtime,
        "cli",
        REGISTRY_SERVICE,
        "resolve",
        &RegistryResolveRequest { id: id.clone() },
    )?;
    if !resolved.found {
        return Err(format!("launch entry not found: {id}"));
    }
    let entry = resolved.entry;
    match invoke_launch_entry(system, &entry) {
        Ok(response_payload) => {
            system.audit(
                actor,
                "launch",
                &entry.id,
                "ok",
                &format!("{} {}", entry.target_service, entry.target_method),
            );
            to_json(&json!({
                "ok": true,
                "id": entry.id,
                "title": entry.title,
                "target_service": entry.target_service,
                "target_method": entry.target_method,
                "bytes": response_payload.len(),
                "payload": String::from_utf8_lossy(&response_payload),
                "payload_hex": hex_encode(&response_payload)
            }))
        }
        Err(error) => {
            system.audit(actor, "launch", &entry.id, "denied", &error);
            Err(error)
        }
    }
}

fn validate_launch_entry(entry: &RegistryEntry) -> Result<(), String> {
    if entry.kind != "launch" {
        return Err(format!("registry entry {} is not a launch entry", entry.id));
    }
    if !entry.enabled {
        return Err(format!("launch entry {} is disabled", entry.id));
    }
    if entry.target_service.is_empty() || entry.target_method.is_empty() {
        return Err(format!("launch entry {} has no target", entry.id));
    }
    if entry.payload.len() > 64 * 1024 {
        return Err(format!("launch entry {} payload exceeds 64 KiB", entry.id));
    }
    Ok(())
}
