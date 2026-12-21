use super::*;

#[derive(Debug, Deserialize)]
struct ConfigGetPayload {
    plugin_id: String,
}

pub(crate) fn config_get(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ConfigGetPayload = parse_payload(payload)?;
    let bytes = system
        .state_store
        .get_config(&request.plugin_id)
        .map_err(|e| format!("read config {}: {e}", request.plugin_id))?;
    let (found, hex, text) = match bytes {
        Some(bytes) => (
            true,
            hex_encode(&bytes),
            String::from_utf8_lossy(&bytes).into_owned(),
        ),
        None => (false, String::new(), String::new()),
    };
    to_json(&json!({
        "plugin_id": request.plugin_id,
        "found": found,
        "config": text,
        "hex": hex
    }))
}

#[derive(Debug, Deserialize)]
struct ConfigSetPayload {
    plugin_id: String,
    #[serde(default)]
    config: Option<String>,
    #[serde(default)]
    hex: Option<String>,
    #[serde(default = "default_true")]
    reload: bool,
}

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn config_set(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: ConfigSetPayload = parse_payload(payload)?;
    if RESERVED_IDS.contains(&request.plugin_id.as_str()) {
        return Err(format!(
            "system plugin {} config is derived from bootstrap",
            request.plugin_id
        ));
    }
    let record = system
        .plugins
        .get(&request.plugin_id)
        .cloned()
        .ok_or_else(|| format!("plugin not found: {}", request.plugin_id))?;
    if record.trust_class == TRUST_SYSTEM {
        return Err(format!(
            "system plugin {} config is derived from bootstrap",
            request.plugin_id
        ));
    }
    let bytes = match (request.config, request.hex) {
        (Some(text), _) => text.into_bytes(),
        (None, Some(hex)) => hex_decode(&hex).map_err(|e| format!("invalid config hex: {e}"))?,
        (None, None) => return Err("config.set requires config or hex".into()),
    };
    if bytes.is_empty() {
        return Err("plugin config must not be empty".into());
    }
    let loaded = system
        .runtime
        .status()
        .map_err(|e| e.to_string())?
        .current
        .iter()
        .any(|generation| generation.plugin_id == request.plugin_id);
    let applied = request.reload && loaded && record.enabled;
    let mut report_json = json!(null);
    if applied {
        let report = reload_plugin_record(
            system,
            &request.plugin_id,
            None,
            None,
            Some(bytes.clone()),
            actor,
            "config",
        )?;
        report_json = json!(report);
    } else {
        system
            .state_store
            .set_config(&request.plugin_id, &bytes)
            .map_err(|e| format!("persist config {}: {e}", request.plugin_id))?;
        system.write_snapshot("config")?;
        system.audit(actor, "config.set", &request.plugin_id, "ok", "saved only");
    }
    to_json(&json!({
        "plugin_id": request.plugin_id,
        "saved": true,
        "applied": applied,
        "reload": report_json
    }))
}

pub(crate) fn config_reload(system: &mut HostSystem, actor: &str) -> Result<Vec<u8>, String> {
    let next = system.config.reload_mutable()?;
    let next_trust = match &next.trusted_keys {
        Some(path) if path.exists() => {
            TrustStore::load_path(path).map_err(|e| format!("load trusted_keys: {e}"))?
        }
        Some(path) => return Err(format!("trusted_keys path not found: {}", path.display())),
        None => TrustStore::default(),
    };
    system.trust_store = next_trust;
    system.config.trust_policy = next.trust_policy;
    system.config.trusted_keys = next.trusted_keys;
    system.config.retire_delay_ms = next.retire_delay_ms;
    system.config.drain_timeout_ms = next.drain_timeout_ms;
    system.config.default_concurrency = next.default_concurrency;
    system.audit(actor, "config.reload", "host", "ok", "config file reloaded");
    to_json(&json!({
        "reloaded": true,
        "trust_policy": system.config.trust_policy.as_str(),
        "trusted_keys": system.config.trusted_keys.as_ref().map(|p| p.to_string_lossy().into_owned()),
        "trusted_key_count": system.trust_store.keys.len(),
        "retire_delay_ms": system.config.retire_delay_ms,
        "drain_timeout_ms": system.config.drain_timeout_ms,
        "default_concurrency": system.config.default_concurrency
    }))
}
