//! Scope (path node attribute) policies persisted in the kernel control
//! store.
//!
//! A scope binds a canonical service path prefix to human-declared node
//! attributes: `required_trust`, `default_grants` and the declarative
//! `execution` target (for example `worker-group:g1` routes every plugin
//! providing that path into a plugin-bridge worker group instead of the
//! in-process native runtime). Policies are applied by `kernel.apply` and
//! resolved by the instance controller when assembling runtimes.

use serde::{Deserialize, Serialize};

/// Node attributes attached to one canonical path prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScopePolicy {
    pub(crate) scope: String,
    #[serde(default)]
    pub(crate) required_trust: Option<String>,
    #[serde(default)]
    pub(crate) default_grants: Vec<String>,
    /// Declarative execution target. `None` keeps the default in-process
    /// native path; `Some("worker-group:<id>")` routes plugins providing
    /// this scope into the named plugin-bridge worker group.
    #[serde(default)]
    pub(crate) execution: Option<String>,
}

impl ScopePolicy {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if clevis_rpc::canonical_grant_path(&self.scope).is_none() {
            return Err(format!("invalid scope path: {}", self.scope));
        }
        if let Some(trust) = &self.required_trust {
            match trust.as_str() {
                "system" | "trusted" | "untrusted" => {}
                other => return Err(format!("invalid required_trust: {other}")),
            }
        }
        for grant in &self.default_grants {
            if clevis_rpc::canonical_grant_path(grant).is_none() {
                return Err(format!("invalid default grant path: {grant}"));
            }
        }
        if let Some(execution) = &self.execution {
            if let Some(group) = execution.strip_prefix("worker-group:") {
                if clevis_bridge_protocol::validate_group_id(group).is_err() {
                    return Err(format!("invalid worker group id: {group}"));
                }
            } else if execution != "local" {
                return Err(format!(
                    "invalid execution target: {execution} (expected local or worker-group:<id>)"
                ));
            }
        }
        Ok(())
    }
}

/// Record of one applied manifest resource (idempotence + prune support).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AppliedRecord {
    pub(crate) spec_hash: String,
    pub(crate) applied_at_ms: u64,
    /// Concrete target the resource manages: the canonical scope path for
    /// `ScopePolicy`, or `plugin_id:service` for `Grant`. Needed because the
    /// resource name is a logical label, not the storage key.
    #[serde(default)]
    pub(crate) target: String,
}
