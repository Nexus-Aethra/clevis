use super::*;

#[derive(Debug, Deserialize)]
struct ScopePayload {
    scope: String,
}

#[derive(Debug, Deserialize)]
struct ScopeSetPayload {
    scope: String,
    #[serde(default)]
    required_trust: Option<String>,
    #[serde(default)]
    default_grants: Vec<String>,
}

pub(crate) fn scope_list(system: &HostSystem) -> Result<Vec<u8>, String> {
    let mut policies: Vec<ScopePolicyInfo> = system.scope_policies.values().cloned().collect();
    policies.sort_by(|left, right| left.scope.cmp(&right.scope));
    to_json(&json!({"policies": policies}))
}

pub(crate) fn scope_get(system: &HostSystem, payload: &[u8]) -> Result<Vec<u8>, String> {
    let request: ScopePayload = parse_payload(payload)?;
    let scope = canonical_grant_path(&request.scope)
        .ok_or_else(|| format!("invalid scope path: {}", request.scope))?;
    let policy = system
        .scope_policies
        .get(&scope)
        .cloned()
        .ok_or_else(|| format!("scope policy not found: {scope}"))?;
    to_json(&policy)
}

pub(crate) fn validate_scope_grant(
    scope: &str,
    required_trust: &str,
    grant: &str,
) -> Result<String, String> {
    let normalized = canonical_grant_path(grant)
        .ok_or_else(|| format!("invalid default grant path: {grant}"))?;
    if required_trust == TRUST_SYSTEM {
        if is_path_within(&normalized, "/system/cli/grant")
            || is_path_within(&normalized, "/system/cli/revoke")
        {
            return Err(format!(
                "scope {scope}: default grants cannot include control-plane mutation paths ({normalized})"
            ));
        }
    } else if grant_touches_system(&normalized) {
        return Err(format!(
            "scope {scope}: ordinary scopes cannot grant system services ({normalized})"
        ));
    }
    Ok(normalized)
}

pub(crate) fn scope_set(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: ScopeSetPayload = parse_payload(payload)?;
    let scope = canonical_grant_path(&request.scope)
        .ok_or_else(|| format!("invalid scope path: {}", request.scope))?;
    let required_trust = if scope_is_system(&scope) {
        TRUST_SYSTEM
    } else {
        TRUST_ORDINARY
    };
    if let Some(requested) = &request.required_trust {
        if requested != required_trust {
            return Err(format!(
                "scope {scope}: required_trust must be {required_trust}, got {requested}"
            ));
        }
    }
    let scope_exists = scope == SYSTEM_ROOT
        || system.plugins.values().any(|record| {
            record
                .mount
                .as_deref()
                .and_then(normalize_path)
                .map(|mount| is_path_within(&scope, &mount))
                .unwrap_or(false)
        });
    if !scope_exists {
        return Err(format!(
            "scope {scope} does not match any current aggregate node; mount a plugin under it first"
        ));
    }
    if required_trust == TRUST_SYSTEM {
        if let Some(record) = system.plugins.values().find(|record| {
            record.trust_class != TRUST_SYSTEM
                && record
                    .mount
                    .as_deref()
                    .and_then(normalize_path)
                    .map(|mount| is_path_within(&scope, &mount))
                    .unwrap_or(false)
        }) {
            return Err(format!(
                "scope {scope} requires system trust but contains ordinary plugin {}",
                record.plugin_id
            ));
        }
    }
    let mut default_grants = Vec::new();
    for grant in &request.default_grants {
        let normalized = validate_scope_grant(&scope, required_trust, grant)?;
        if !default_grants.contains(&normalized) {
            default_grants.push(normalized);
        }
    }
    default_grants.sort();
    let policy = ScopePolicyInfo {
        scope: scope.clone(),
        required_trust: required_trust.into(),
        default_grants,
        updated_at: now_ms(),
    };
    let previous = system.scope_policies.insert(scope.clone(), policy.clone());
    if let Err(error) = system.control.put_scope_policy(&ScopePolicyRecord {
        scope: policy.scope.clone(),
        required_trust: policy.required_trust.clone(),
        default_grants: policy.default_grants.clone(),
        updated_at: policy.updated_at,
    }) {
        match previous {
            Some(previous) => {
                system.scope_policies.insert(scope, previous);
            }
            None => {
                system.scope_policies.remove(&scope);
            }
        }
        return Err(format!("persist scope policy: {error}"));
    }
    system.recompute_inherited_permissions();
    system.write_snapshot("scope")?;
    system.audit(
        actor,
        "scope.set",
        &scope,
        "ok",
        &format!(
            "required_trust={} default_grants={}",
            policy.required_trust,
            policy.default_grants.join(",")
        ),
    );
    to_json(&json!({"ok": true, "policy": policy}))
}

pub(crate) fn scope_remove(
    system: &mut HostSystem,
    actor: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    let request: ScopePayload = parse_payload(payload)?;
    let scope = canonical_grant_path(&request.scope)
        .ok_or_else(|| format!("invalid scope path: {}", request.scope))?;
    if scope == SYSTEM_ROOT {
        return Err("the /system scope policy cannot be removed".into());
    }
    let Some(previous) = system.scope_policies.remove(&scope) else {
        return Err(format!("scope policy not found: {scope}"));
    };
    if let Err(error) = system.control.delete_scope_policy(&scope) {
        system.scope_policies.insert(scope, previous);
        return Err(format!("delete scope policy: {error}"));
    }
    system.recompute_inherited_permissions();
    system.write_snapshot("scope")?;
    system.audit(actor, "scope.remove", &scope, "ok", "removed");
    to_json(&json!({"ok": true, "scope": scope, "removed": true}))
}

pub(crate) fn scope_is_system(scope: &str) -> bool {
    is_system_path(scope)
}
