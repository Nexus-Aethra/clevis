use super::*;

#[derive(Debug, Deserialize)]
struct PermissionPayload {
    plugin_id: String,
    service: String,
}

pub(crate) fn validate_grant_for_plugin(
    system: &HostSystem,
    plugin_id: &str,
    service: &str,
) -> Result<String, String> {
    let normalized = canonical_grant_path(service)
        .ok_or_else(|| format!("invalid service grant path: {service}"))?;
    let internal = matches!(plugin_id, "host" | "cli" | "cli-control");
    let system_plugin = system
        .plugins
        .get(plugin_id)
        .map(|record| record.trust_class == TRUST_SYSTEM)
        .unwrap_or(false);
    if !internal && !system_plugin && grant_touches_system(&normalized) {
        return Err(format!(
            "PERMISSION_DENIED: system service {normalized} cannot be granted to {plugin_id}"
        ));
    }
    Ok(normalized)
}

pub(crate) fn grant(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: PermissionPayload = parse_payload(payload)?;
    let service = match validate_grant_for_plugin(system, &request.plugin_id, &request.service) {
        Ok(service) => service,
        Err(error) => {
            system.audit(actor, "grant", &request.plugin_id, "denied", &error);
            return Err(error);
        }
    };
    system
        .runtime
        .grant(request.plugin_id.clone(), service.clone());
    system.sync_grants()?;
    system.write_snapshot("grant")?;
    let effective = system.runtime.allows(&request.plugin_id, &service);
    system.audit(actor, "grant", &request.plugin_id, "ok", &service);
    to_json(&json!({
        "ok": true,
        "plugin_id": request.plugin_id,
        "service": service,
        "effective": effective
    }))
}

pub(crate) fn revoke(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: PermissionPayload = parse_payload(payload)?;
    let service = canonical_grant_path(&request.service)
        .ok_or_else(|| format!("invalid service grant path: {}", request.service))?;
    let removed = system.runtime.revoke(&request.plugin_id, &service);
    system.sync_grants()?;
    system.write_snapshot("revoke")?;
    let effective = system.runtime.allows(&request.plugin_id, &service);
    system.audit(
        actor,
        "revoke",
        &request.plugin_id,
        "ok",
        &format!("{service} removed={removed} effective={effective}"),
    );
    to_json(&json!({
        "ok": true,
        "plugin_id": request.plugin_id,
        "service": service,
        "removed": removed,
        "effective": effective
    }))
}
