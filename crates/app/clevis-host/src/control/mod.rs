mod admit;
mod autostart;
mod config;
mod history;
mod install;
mod launch;
mod lifecycle;
mod permissions;
mod queries;
mod scope;

use crate::adapter::{invoke_typed, PathRecord, ScopePolicyRecord, ADMIN_SERVICE};
use crate::system::{
    build_plugin_spec, is_host_managed_plugin_path, is_system_manifest, now_ms, HostSystem,
};
use clevis_manifest::{is_path_within, normalize_path, Manifest};
use clevis_rpc::{
    canonical_grant_path, grant_touches_system, is_system_path, ReloadReport, ReloadRequest,
    RpcRequest, ScopePolicyInfo, RPC_VERSION, SYSTEM_ROOT, TRUST_ORDINARY, TRUST_SYSTEM,
};
use clevis_trust::{artifact_hash_hex, hex_decode, hex_encode, verify_library, TrustStore};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

const RESERVED_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb", "plugin-bridge"];

pub(crate) use admit::*;
pub(crate) use config::*;
pub(crate) use launch::{invoke_launch_entry, launch};
pub(crate) use lifecycle::reload_plugin_record;
pub(crate) use lifecycle::*;
pub(crate) use permissions::*;
pub(crate) use queries::*;
pub(crate) use scope::*;

pub fn handle(
    system: &mut HostSystem,
    actor: &str,
    method: &str,
    payload: &[u8],
) -> Result<Vec<u8>, String> {
    match method {
        "snapshot.current" => {
            let snapshot = system.current_snapshot()?;
            to_json(&snapshot)
        }
        "status" => {
            let status = system.runtime.status().map_err(|e| e.to_string())?;
            to_json(&status)
        }
        "plugin.reload" => reload(system, actor, payload),
        "plugin.rollback" => rollback(system, actor, payload),
        "plugin.unload" => set_enabled(system, actor, payload, false, "unload"),
        "plugin.disable" => set_enabled(system, actor, payload, false, "disable"),
        "plugin.enable" => set_enabled(system, actor, payload, true, "enable"),
        "plugin.admit" => admit(system, actor, payload),
        "plugin.install" => install::install(system, actor, payload, false),
        "plugin.update" => install::install(system, actor, payload, true),
        "scope.list" => scope_list(system),
        "scope.get" => scope_get(system, payload),
        "scope.set" => scope_set(system, actor, payload),
        "scope.remove" => scope_remove(system, actor, payload),
        "snapshot.list" => history::list(system, payload),
        "snapshot.get" => history::get(system, payload),
        "snapshot.diff" => history::diff(system, payload),
        "snapshot.restore" => history::restore(system, actor, payload),
        "config.get" => config_get(system, payload),
        "config.set" => config_set(system, actor, payload),
        "config.reload" => config_reload(system, actor),
        "audit.list" => audit_list(system, payload),
        "call" => call(system, payload),
        "launch" => launch(system, actor, payload),
        "launch.entries" => autostart::launch_entries(system, payload),
        "launch.package" => autostart::launch_package(system, actor, payload),
        "autostart.list" => autostart::autostart_list(system, payload),
        "autostart.enable" => autostart::autostart_enable(system, actor, payload),
        "autostart.disable" => autostart::autostart_disable(system, actor, payload),
        "migrate.status" => migrate_status(system),
        "trust.verify" => trust_verify(system, payload),
        "backend.list" => to_json(&json!({
            "token_version": clevis_core::CAPABILITY_TOKEN_VERSION,
            "backends": clevis_core::plugin_backends()
        })),
        "grant" => grant(system, actor, payload),
        "revoke" => revoke(system, actor, payload),
        _ => Err(format!("unknown host control method: {method}")),
    }
}

fn parse_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, String> {
    if payload.is_empty() {
        serde_json::from_slice(b"{}").map_err(|e| format!("parse request: {e}"))
    } else {
        serde_json::from_slice(payload).map_err(|e| format!("parse request: {e}"))
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|e| format!("encode response: {e}"))
}
