use clevis_kernel_api::{KernelDataOp, VKernelId};
use clevis_rpc::{
    VKernelConfigRequest, VKernelConfigResponse, VKernelCreateRequest, VKernelCurrentResponse,
    VKernelGrantRequest, VKernelGrantResponse,
};
use clevis_trust::{hex_decode, hex_encode};
use serde_json::json;
use std::sync::Arc;

use super::context::CallOrigin;
use super::{Kernel, VKernelSpec};
use crate::CoreError;

mod support;
use support::*;

/// Handles kernel/v-kernel control methods (JSON payloads). The same handler
/// is used by the kernel control socket and direct tests.
pub fn handle_control(
    kernel: &Arc<Kernel>,
    target_hint: Option<&VKernelId>,
    actor: &str,
    method: &str,
    payload: &[u8],
) -> Result<Vec<u8>, CoreError> {
    let normalized_method = if method == "grant" {
        Some("vkernel.grant".to_string())
    } else if method == "revoke" {
        Some("vkernel.revoke".to_string())
    } else if let Some(rest) = method.strip_prefix("scope.") {
        // CLI/TUI still speak the legacy `scope.*` verbs; route them to the
        // unified node-attribute control methods.
        Some(format!("kernel.scope_{rest}"))
    } else {
        method
            .strip_prefix("instance.")
            .map(|rest| format!("vkernel.{rest}"))
    };
    let method = normalized_method.as_deref().unwrap_or(method);

    match method {
        "kernel.apply" => {
            let result = super::apply::apply_manifest(kernel, payload, actor, target_hint);
            match &result {
                Ok(_) => {
                    let _ = kernel.core.audit_event(
                        "kernel",
                        actor,
                        "kernel.apply",
                        "manifest",
                        None,
                        None,
                        "ok",
                        &format!("bytes={}", payload.len()),
                    );
                }
                Err(error) => {
                    let _ = kernel.core.audit_event(
                        "kernel",
                        actor,
                        "kernel.apply",
                        "manifest",
                        None,
                        None,
                        error.kernel_code().unwrap_or("error"),
                        &error.to_string(),
                    );
                }
            }
            result
        }
        "kernel.scope_list" => {
            let request: ScopeLookup = if payload.is_empty() {
                ScopeLookup::default()
            } else {
                serde_json::from_slice(payload)
                    .map_err(|error| CoreError::kernel("BAD_REQUEST", format!("parse kernel.scope_list: {error}")))?
            };
            let target = resolve_target(request.vkernel.as_deref(), None, target_hint, kernel)?;
            let policies = kernel.core.control.load_scopes_for(target.as_str())?;
            serde_json::to_vec(&json!({ "policies": policies }))
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.scope_get" => {
            let request: ScopeLookup = serde_json::from_slice(payload)
                .map_err(|error| CoreError::kernel("BAD_REQUEST", format!("parse kernel.scope_get: {error}")))?;
            let scope = request.scope.ok_or_else(|| {
                CoreError::kernel("BAD_REQUEST", "kernel.scope_get requires scope")
            })?;
            let target = resolve_target(request.vkernel.as_deref(), None, target_hint, kernel)?;
            let canonical = clevis_rpc::canonical_grant_path(&scope)
                .ok_or_else(|| CoreError::kernel("DATA_VALIDATION", format!("invalid scope path: {scope}")))?;
            let policy = kernel.core.control.load_scope(target.as_str(), &canonical)?;
            serde_json::to_vec(&json!({ "policy": policy }))
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.scope_set" => {
            let value = parse_value(payload)?;
            let request: ScopeSetRequest = serde_json::from_value(value)
                .map_err(|error| CoreError::kernel("BAD_REQUEST", format!("parse kernel.scope_set: {error}")))?;
            let scope = clevis_rpc::canonical_grant_path(&request.scope)
                .ok_or_else(|| CoreError::kernel("DATA_VALIDATION", format!("invalid scope path: {}", request.scope)))?;
            let target = resolve_target(request.vkernel.as_deref(), None, target_hint, kernel)?;
            // Patch semantics: omitted attributes keep their persisted value,
            // so `scope set --execution ...` never wipes default grants or
            // trust requirements set earlier.
            let existing = kernel.core.control.load_scope(target.as_str(), &scope)?;
            let policy = super::scope::ScopePolicy {
                scope: scope.clone(),
                required_trust: request
                    .required_trust
                    .or_else(|| existing.as_ref().and_then(|item| item.required_trust.clone())),
                default_grants: request
                    .default_grants
                    .or_else(|| existing.as_ref().map(|item| item.default_grants.clone()))
                    .unwrap_or_default(),
                execution: request
                    .execution
                    .or_else(|| existing.as_ref().and_then(|item| item.execution.clone())),
            };
            policy.validate().map_err(|message| {
                CoreError::kernel("DATA_VALIDATION", format!("scope {scope}: {message}"))
            })?;
            kernel.core.control.save_scope(target.as_str(), &policy)?;
            // Attribute trigger: a running instance reconciles immediately;
            // a stopped one picks the attribute up on next start.
            let warnings = kernel.trigger_scope_reconcile(target.as_str());
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": target.as_str(),
                "scope": scope,
                "warnings": warnings
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.scope_remove" => {
            let request: ScopeLookup = serde_json::from_slice(payload)
                .map_err(|error| CoreError::kernel("BAD_REQUEST", format!("parse kernel.scope_remove: {error}")))?;
            let scope = request.scope.ok_or_else(|| {
                CoreError::kernel("BAD_REQUEST", "kernel.scope_remove requires scope")
            })?;
            let target = resolve_target(request.vkernel.as_deref(), None, target_hint, kernel)?;
            let canonical = clevis_rpc::canonical_grant_path(&scope)
                .ok_or_else(|| CoreError::kernel("DATA_VALIDATION", format!("invalid scope path: {scope}")))?;
            kernel.core.control.delete_scope(target.as_str(), &canonical)?;
            let warnings = kernel.trigger_scope_reconcile(target.as_str());
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": target.as_str(),
                "scope": canonical,
                "warnings": warnings
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.status" => {
            let meta = kernel
                .core
                .meta
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?;
            serde_json::to_vec(&json!({
                "format_version": meta.format_version,
                "base_revision": meta.base_revision,
                "kernel_services": meta.kernel_services,
                "current": kernel.current_vkernel(),
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.services" => {
            let services = kernel.kernel_services_status()?;
            let meta = kernel
                .core
                .meta
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?;
            serde_json::to_vec(&json!({
                "format_version": meta.format_version,
                "base_revision": meta.base_revision,
                "services": services,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.gc" => {
            let value = parse_value(payload)?;
            let request: KernelGcPayload = if value
                .as_object()
                .map(|object| object.is_empty())
                .unwrap_or(false)
            {
                KernelGcPayload::default()
            } else {
                serde_json::from_value(value).map_err(|error| {
                    CoreError::kernel("BAD_REQUEST", format!("parse kernel.gc: {error}"))
                })?
            };
            let dry_run = request.dry_run.unwrap_or(true);
            let grace_ms = request.grace_ms.unwrap_or(0);
            let retain = request
                .retain
                .unwrap_or(clevis_repo::DEFAULT_RETAIN_REVISIONS);
            let run_repo = request.repo.unwrap_or(true);
            let run_data = request.data.unwrap_or(true);
            let repo_plan = if run_repo {
                match kernel.gc_repo(dry_run, retain.max(1), grace_ms) {
                    Ok(plan) => Some(
                        serde_json::to_value(plan)
                            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))?,
                    ),
                    Err(error) if error.kernel_code() == Some("KERNEL_REPO_NOT_INITIALIZED") => {
                        None
                    }
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            let data_plan = if run_data {
                Some(kernel.gc_data(dry_run, grace_ms)?)
            } else {
                None
            };
            let data_summary = data_plan
                .as_ref()
                .map(clevis_core_summary)
                .unwrap_or_else(|| json!({"dry_run": dry_run}));
            serde_json::to_vec(&json!({
                "ok": true,
                "dry_run": dry_run,
                "grace_ms": grace_ms,
                "repo": repo_plan,
                "data": data_summary,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.plugins" => {
            let catalog =
                kernel.core.catalog.read().map_err(|_| {
                    CoreError::kernel("KERNEL_BUSY", "kernel catalog lock poisoned")
                })?;
            let mut plugins = Vec::new();
            for entry in catalog.entries.values() {
                if entry.layer != clevis_manifest::Layer::VKernel {
                    continue;
                }
                plugins.push(json!({
                    "id": entry.plugin_id,
                    "version": entry.manifest.plugin.version,
                    "description": entry.manifest.plugin.description,
                    "available": entry.artifact_sha256.is_some(),
                    "layer": entry.layer.as_str(),
                    "mount": display_mount_path(entry.manifest.plugin.mount.as_deref(), &entry.plugin_id),
                }));
            }
            serde_json::to_vec(&json!({
                "format_version": clevis_rpc::KERNEL_CONTROL_FORMAT_VERSION,
                "plugins": plugins,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.repo_catalog" => {
            let status = kernel.plugin_repository_status()?;
            let catalog =
                kernel.core.catalog.read().map_err(|_| {
                    CoreError::kernel("KERNEL_BUSY", "kernel catalog lock poisoned")
                })?;
            let mut entries = Vec::new();
            for entry in catalog.entries.values() {
                // Repository browser lists every catalog package by its mount
                // path (including plugins-repo itself); the UI marks layer and
                // only offers v-kernel plugins for instance selection.
                let mount = display_mount_path(
                    entry.manifest.plugin.mount.as_deref(),
                    &entry.plugin_id,
                );
                entries.push((mount, entry));
            }
            entries.sort_by(|left, right| {
                left.0
                    .cmp(&right.0)
                    .then_with(|| left.1.plugin_id.cmp(&right.1.plugin_id))
            });
            let plugins: Vec<_> = entries
                .into_iter()
                .map(|(mount, entry)| {
                    json!({
                        "id": entry.plugin_id,
                        "version": entry.manifest.plugin.version,
                        "description": entry.manifest.plugin.description,
                        "available": entry.artifact_sha256.is_some(),
                        "layer": entry.layer.as_str(),
                        "mount": mount,
                        "trust_class": entry.trust_class,
                    })
                })
                .collect();
            serde_json::to_vec(&json!({
                "format_version": clevis_rpc::KERNEL_CONTROL_FORMAT_VERSION,
                "initialized": status.initialized,
                "revision": status.revision,
                "package_entries": status.package_entries,
                "catalog_plugins": status.catalog_plugins,
                "plugins": plugins,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.plugin_load" => {
            let value = parse_value(payload)?;
            let source = object_field_string(&value, &["source"])?.ok_or_else(|| {
                CoreError::kernel("BAD_REQUEST", "kernel.plugin_load requires source")
            })?;
            let message = object_field_string(&value, &["message"])?;
            let report = kernel.load_plugin_package(std::path::Path::new(&source), message)?;
            let mut response = serde_json::to_value(&report)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))?;
            if let Some(object) = response.as_object_mut() {
                object.insert("ok".into(), json!(true));
            }
            serde_json::to_vec(&response)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "kernel.repo_status" => {
            let status = kernel.plugin_repository_status()?;
            let mut response = serde_json::to_value(&status)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))?;
            if let Some(object) = response.as_object_mut() {
                object.insert("ok".into(), json!(true));
            }
            serde_json::to_vec(&response)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "data_dir.show" | "data_dir.status" => {
            let profile = &kernel.core.profile;
            let format = clevis_repo::profile::read_layout_format(&profile.data_dir)
                .map_err(profile_error_to_core)?;
            serde_json::to_vec(&json!({
                "config_root": profile.config_root.to_string_lossy(),
                "config_file": profile.config_file.to_string_lossy(),
                "data_dir": profile.data_dir.to_string_lossy(),
                "control_socket": profile.control_socket.to_string_lossy(),
                "format_version": format.format_version,
                "root_kind": format.root_kind,
                "trust_policy": profile.trust_policy,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "data_dir.migrate" => {
            let value = parse_value(payload)?;
            let target = object_field_string(&value, &["new_data_dir", "path"])?
                .map(|path| path.trim().to_string())
                .filter(|path| !path.is_empty())
                .ok_or_else(|| {
                    CoreError::kernel(
                        "BAD_REQUEST",
                        "data_dir.migrate requires a non-empty new_data_dir path",
                    )
                })?;
            let outcome =
                migrate_data_dir_for_profile(&kernel.core.profile, std::path::Path::new(&target))
                    .map_err(profile_error_to_core)?;
            serde_json::to_vec(&outcome)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.list" => {
            let response = kernel.list_vkernels_response()?;
            serde_json::to_vec(&response)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.current" => {
            let current = kernel.current_vkernel();
            serde_json::to_vec(&VKernelCurrentResponse { current })
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.create" => {
            let value = parse_value(payload)?;
            let request: VKernelCreateRequest = serde_json::from_value(value).map_err(|error| {
                CoreError::kernel("BAD_REQUEST", format!("parse vkernel.create: {error}"))
            })?;
            let kernel_services = match request.kernel_services {
                Some(services) => services,
                None => kernel
                    .core
                    .meta
                    .lock()
                    .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?
                    .kernel_services
                    .clone(),
            };
            let spec = VKernelSpec {
                id: request.id,
                display_name: request.display_name,
                kernel_services,
                plugins: request.plugins.unwrap_or_default(),
                enabled: request.enabled.unwrap_or(true),
            };
            let id = kernel.create_vkernel(spec)?;
            action_response(kernel, &id, None)
        }
        "vkernel.status" | "vkernel.get" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            let info = kernel.vkernel_info(&id)?;
            serde_json::to_vec(&info)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.plugins" | "vkernel.plugin_tree" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            let tree = kernel.plugin_tree(&id)?;
            serde_json::to_vec(&tree)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.start" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            kernel.start_vkernel(&id)?;
            action_response(kernel, &id, None)
        }
        "vkernel.stop" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            kernel.stop_vkernel(&id)?;
            action_response(kernel, &id, None)
        }
        "vkernel.delete" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let purge = object_field_bool(&value, "purge_data")?.unwrap_or(false);
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            kernel.delete_vkernel(&id, purge)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "purged_data": purge,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.enable" | "vkernel.disable" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            kernel.set_vkernel_enabled(&id, method == "vkernel.enable")?;
            action_response(kernel, &id, None)
        }
        "vkernel.switch" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id_raw = match id_field {
                Some(id) => id,
                None => match target_hint {
                    Some(hint) => hint.as_str().to_string(),
                    None => {
                        return Err(CoreError::kernel(
                            "BAD_REQUEST",
                            "vkernel.switch requires an id",
                        ))
                    }
                },
            };
            let id = VKernelId::parse(&id_raw).map_err(|error| {
                CoreError::kernel(
                    "VKERNEL_ID_INVALID",
                    format!("invalid v-kernel id {id_raw:?}: {error}"),
                )
            })?;
            kernel.switch_current(&id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "current": id.as_str(),
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.config_set" => {
            let value = parse_value(payload)?;
            let request: VKernelConfigRequest = serde_json::from_value(value).map_err(|error| {
                CoreError::kernel("BAD_REQUEST", format!("parse vkernel.config_set: {error}"))
            })?;
            let id = resolve_target(None, request.vkernel.as_deref(), target_hint, kernel)?;
            if request.plugin_id.trim().is_empty() {
                return Err(CoreError::kernel(
                    "BAD_REQUEST",
                    "vkernel.config_set requires plugin_id",
                ));
            }
            let bytes = match (request.value, request.value_hex) {
                (Some(text), _) => text.into_bytes(),
                (None, Some(hex)) => hex_decode(&hex).map_err(|error| {
                    CoreError::kernel("BAD_REQUEST", format!("invalid value_hex: {error}"))
                })?,
                (None, None) => {
                    return Err(CoreError::kernel(
                        "BAD_REQUEST",
                        "vkernel.config_set requires value or value_hex",
                    ))
                }
            };
            execute_in_caller(
                kernel,
                &id,
                &request.plugin_id,
                KernelDataOp::ConfigSet {
                    value: bytes.clone(),
                },
                None,
            )?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": request.plugin_id,
                "bytes": bytes.len(),
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.config_get" => {
            let value = parse_value(payload)?;
            let vkernel = object_field_string(&value, &["vkernel", "id"])?;
            let plugin_id = object_field_string(&value, &["plugin_id"])?.ok_or_else(|| {
                CoreError::kernel("BAD_REQUEST", "vkernel.config_get requires plugin_id")
            })?;
            let id = resolve_target(None, vkernel.as_deref(), target_hint, kernel)?;
            match execute_in_caller(kernel, &id, &plugin_id, KernelDataOp::ConfigGet, None) {
                Ok(Some(bytes)) => {
                    let response = VKernelConfigResponse {
                        plugin_id,
                        found: true,
                        value: String::from_utf8_lossy(&bytes).into_owned(),
                        value_hex: hex_encode(&bytes),
                        bytes: bytes.len(),
                    };
                    serde_json::to_vec(&response)
                        .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
                }
                Ok(None) => {
                    let response = VKernelConfigResponse {
                        plugin_id,
                        found: true,
                        value: String::new(),
                        value_hex: String::new(),
                        bytes: 0,
                    };
                    serde_json::to_vec(&response)
                        .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
                }
                Err(error) if error.kernel_code() == Some("DATA_NOT_FOUND") => {
                    let response = VKernelConfigResponse {
                        plugin_id,
                        found: false,
                        value: String::new(),
                        value_hex: String::new(),
                        bytes: 0,
                    };
                    serde_json::to_vec(&response)
                        .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
                }
                Err(error) => Err(error),
            }
        }
        "vkernel.config_delete" => {
            let value = parse_value(payload)?;
            let vkernel = object_field_string(&value, &["vkernel", "id"])?;
            let plugin_id = object_field_string(&value, &["plugin_id"])?.ok_or_else(|| {
                CoreError::kernel("BAD_REQUEST", "vkernel.config_delete requires plugin_id")
            })?;
            let id = resolve_target(None, vkernel.as_deref(), target_hint, kernel)?;
            let removed =
                execute_in_caller(kernel, &id, &plugin_id, KernelDataOp::ConfigDelete, None)?
                    .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
                    .unwrap_or(false);
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": plugin_id,
                "removed": removed,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.backup" => {
            let value = parse_value(payload)?;
            let request: VKernelBackupRequest = serde_json::from_value(value).map_err(|error| {
                CoreError::kernel("BAD_REQUEST", format!("parse vkernel.backup: {error}"))
            })?;
            let raw = request
                .id
                .or(request.vkernel)
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "vkernel.backup requires id"))?;
            let id = VKernelId::parse(&raw).map_err(|error| {
                CoreError::kernel(
                    "VKERNEL_ID_INVALID",
                    format!("invalid v-kernel id {raw:?}: {error}"),
                )
            })?;
            let backup = kernel.backup_vkernel(&id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "backup_path": backup.backup_path.to_string_lossy(),
                "files": backup.files,
                "bytes": backup.bytes,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.restore" => {
            let value = parse_value(payload)?;
            let request: VKernelRestoreRequest =
                serde_json::from_value(value).map_err(|error| {
                    CoreError::kernel("BAD_REQUEST", format!("parse vkernel.restore: {error}"))
                })?;
            let raw = request
                .id
                .or(request.vkernel)
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "vkernel.restore requires id"))?;
            let id = VKernelId::parse(&raw).map_err(|error| {
                CoreError::kernel(
                    "VKERNEL_ID_INVALID",
                    format!("invalid v-kernel id {raw:?}: {error}"),
                )
            })?;
            kernel.restore_vkernel(&id, std::path::Path::new(&request.path))?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.install" | "vkernel.plugin_install" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            let plugin_id =
                object_field_string(&value, &["plugin_id", "plugin"])?.ok_or_else(|| {
                    CoreError::kernel("BAD_REQUEST", "vkernel.install requires plugin_id")
                })?;
            let plugin_id = plugin_id.trim().to_string();
            if plugin_id.is_empty() {
                return Err(CoreError::kernel(
                    "BAD_REQUEST",
                    "vkernel.install requires a non-empty plugin_id",
                ));
            }
            let info = kernel.install_plugin(&id, &plugin_id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": plugin_id,
                "info": info,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.uninstall" | "vkernel.plugin_uninstall" => {
            let value = parse_value(payload)?;
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let id = resolve_target(id_field.as_deref(), None, target_hint, kernel)?;
            let plugin_id =
                object_field_string(&value, &["plugin_id", "plugin"])?.ok_or_else(|| {
                    CoreError::kernel("BAD_REQUEST", "vkernel.uninstall requires plugin_id")
                })?;
            let plugin_id = plugin_id.trim().to_string();
            if plugin_id.is_empty() {
                return Err(CoreError::kernel(
                    "BAD_REQUEST",
                    "vkernel.uninstall requires a non-empty plugin_id",
                ));
            }
            let info = kernel.uninstall_plugin(&id, &plugin_id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": plugin_id,
                "info": info,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.upgrade" => {
            let value = parse_value(payload)?;
            let request: VKernelUpgradeRequest =
                serde_json::from_value(value).map_err(|error| {
                    CoreError::kernel("BAD_REQUEST", format!("parse vkernel.upgrade: {error}"))
                })?;
            let raw = request
                .id
                .or(request.vkernel)
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "vkernel.upgrade requires id"))?;
            let id = VKernelId::parse(&raw).map_err(|error| {
                CoreError::kernel(
                    "VKERNEL_ID_INVALID",
                    format!("invalid v-kernel id {raw:?}: {error}"),
                )
            })?;
            let info = kernel.upgrade_vkernel(&id, request.revision, request.plugins)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "info": info,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.rollback" => {
            let value = parse_value(payload)?;
            let request: VKernelBackupRequest = serde_json::from_value(value).map_err(|error| {
                CoreError::kernel("BAD_REQUEST", format!("parse vkernel.rollback: {error}"))
            })?;
            let raw = request
                .id
                .or(request.vkernel)
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "vkernel.rollback requires id"))?;
            let id = VKernelId::parse(&raw).map_err(|error| {
                CoreError::kernel(
                    "VKERNEL_ID_INVALID",
                    format!("invalid v-kernel id {raw:?}: {error}"),
                )
            })?;
            let info = kernel.rollback_vkernel(&id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "info": info,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.grant" | "vkernel.revoke" => {
            let value = parse_value(payload)?;
            let request: VKernelGrantRequest = serde_json::from_value(value).map_err(|error| {
                CoreError::kernel("BAD_REQUEST", format!("parse {method}: {error}"))
            })?;
            let id = resolve_target(None, request.vkernel.as_deref(), target_hint, kernel)?;
            let canonical =
                clevis_rpc::canonical_grant_path(&request.service).ok_or_else(|| {
                    CoreError::kernel(
                        "BAD_REQUEST",
                        format!("invalid service grant path: {}", request.service),
                    )
                })?;
            let (effective, removed) = if method == "vkernel.grant" {
                (kernel.grant(&id, &request.plugin_id, &canonical)?, None)
            } else {
                let removed = kernel.revoke(&id, &request.plugin_id, &canonical)?;
                let effective = kernel
                    .runtime_for(&id)
                    .map(|runtime| runtime.runtime.allows(&request.plugin_id, &canonical))
                    .unwrap_or(false);
                (effective, Some(removed))
            };
            let response = VKernelGrantResponse {
                ok: true,
                plugin_id: request.plugin_id,
                service: canonical,
                effective,
                removed,
            };
            serde_json::to_vec(&response)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "vkernel.data_call" => {
            let text = std::str::from_utf8(payload).map_err(|error| {
                CoreError::kernel(
                    "BAD_REQUEST",
                    format!("data_call payload is not UTF-8: {error}"),
                )
            })?;
            let id = resolve_target(None, None, target_hint, kernel)?;
            let response = kernel.execute_json_data_request(&id, actor, CallOrigin::Control, text);
            serde_json::to_vec(&response)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        // Kernel-native compatibility surface used by the GPUI shell and CLI.
        // These are real v-kernel operations or explicit empty views, never a
        // second HostSystem control runtime.
        "snapshot.current" | "status" => {
            let value = if payload.is_empty() {
                json!({})
            } else {
                parse_value(payload)?
            };
            let id_field = object_field_string(&value, &["id", "vkernel"])?;
            let target = resolve_target(id_field.as_deref(), None, target_hint, kernel).ok();
            super::compat::build_snapshot(kernel, target.as_ref())
        }
        "audit.list" => {
            let value = parse_value(payload)?;
            let limit = value
                .get("limit")
                .and_then(|limit| limit.as_u64())
                .unwrap_or(40)
                .min(500) as usize;
            let plugin_filter = value
                .get("plugin_id")
                .and_then(|item| item.as_str())
                .filter(|item| !item.is_empty())
                .map(str::to_string);
            let action_filter = value
                .get("action")
                .and_then(|item| item.as_str())
                .filter(|item| !item.is_empty())
                .map(str::to_string);
            let entries = kernel.audit_entries_desc(limit, |entry| {
                let plugin_ok = plugin_filter
                    .as_deref()
                    .map(|needle| {
                        entry.object == needle
                            || entry.actor == needle
                            || entry.object.ends_with(&format!("/{needle}"))
                    })
                    .unwrap_or(true);
                let action_ok = action_filter
                    .as_deref()
                    .map(|needle| {
                        entry.op == needle || entry.op.starts_with(&format!("{needle}."))
                    })
                    .unwrap_or(true);
                plugin_ok && action_ok
            })?;
            let events: Vec<_> = entries
                .into_iter()
                .map(|entry| {
                    json!({
                        "seq": entry.seq,
                        "timestamp_ms": entry.ts_ms,
                        "actor": entry.actor,
                        "action": entry.op,
                        "target": format!("{}/{}", entry.vkernel, entry.object),
                        "outcome": entry.outcome,
                        "detail": entry.detail,
                    })
                })
                .collect();
            serde_json::to_vec(&json!({ "events": events }))
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "config.get" => {
            let value = parse_value(payload)?;
            let plugin_id = object_field_string(&value, &["plugin_id"])?
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "config.get requires plugin_id"))?;
            let id = resolve_target(None, None, target_hint, kernel)?;
            let response =
                match execute_in_caller(kernel, &id, &plugin_id, KernelDataOp::ConfigGet, None) {
                    Ok(Some(bytes)) => json!({
                        "plugin_id": plugin_id,
                        "found": true,
                        "config": String::from_utf8_lossy(&bytes),
                        "value": String::from_utf8_lossy(&bytes),
                        "value_hex": hex_encode(&bytes),
                        "bytes": bytes.len(),
                    }),
                    Ok(None) => json!({
                        "plugin_id": plugin_id,
                        "found": false,
                        "config": "",
                        "value": "",
                        "value_hex": "",
                        "bytes": 0,
                    }),
                    Err(error) if error.kernel_code() == Some("DATA_NOT_FOUND") => json!({
                        "plugin_id": plugin_id,
                        "found": false,
                        "config": "",
                        "value": "",
                        "value_hex": "",
                        "bytes": 0,
                    }),
                    Err(error) => return Err(error),
                };
            serde_json::to_vec(&response)
                .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "config.set" => {
            let value = parse_value(payload)?;
            let plugin_id = object_field_string(&value, &["plugin_id"])?
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "config.set requires plugin_id"))?;
            let text = object_field_string(&value, &["config", "value"])?.unwrap_or_default();
            let id = resolve_target(None, None, target_hint, kernel)?;
            let bytes = text.into_bytes();
            execute_in_caller(
                kernel,
                &id,
                &plugin_id,
                KernelDataOp::ConfigSet {
                    value: bytes.clone(),
                },
                None,
            )?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": plugin_id,
                "bytes": bytes.len(),
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "config.reload" => serde_json::to_vec(&json!({ "ok": true }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string())),
        "launch.entries" => serde_json::to_vec(&json!({
            "autostart_dir": "",
            "entries": [],
        }))
        .map_err(|error| CoreError::kernel("ENCODE", error.to_string())),
        "autostart.list" => serde_json::to_vec(&json!({ "entries": [] }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string())),
        "plugin.reload" => {
            parse_value(payload)?;
            let id = resolve_target(None, None, target_hint, kernel)?;
            let was_running = kernel
                .vkernel_info(&id)
                .map(|info| info.running)
                .unwrap_or(false);
            if was_running {
                kernel.stop_vkernel(&id)?;
            }
            kernel.start_vkernel(&id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "reloaded": true,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "plugin.enable" => {
            let value = parse_value(payload)?;
            let plugin_id = object_field_string(&value, &["plugin_id"])?
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "plugin.enable requires plugin_id"))?;
            let id = resolve_target(None, None, target_hint, kernel)?;
            kernel.install_plugin(&id, &plugin_id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": plugin_id,
                "installed": true,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "plugin.unload" => {
            let value = parse_value(payload)?;
            let plugin_id = object_field_string(&value, &["plugin_id"])?
                .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "plugin.unload requires plugin_id"))?;
            let id = resolve_target(None, None, target_hint, kernel)?;
            kernel.uninstall_plugin(&id, &plugin_id)?;
            serde_json::to_vec(&json!({
                "ok": true,
                "vkernel": id.as_str(),
                "plugin_id": plugin_id,
                "installed": false,
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        "plugin.disable" | "plugin.rollback" | "launch.package" | "launch.autostart.enable"
        | "launch.autostart.disable" | "autostart.enable" | "autostart.disable" => {
            Err(CoreError::kernel(
                "NOT_SUPPORTED",
                format!("{method} is a legacy HostSystem operation; use kernel.*/vkernel.* commands or clevis-packager"),
            ))
        }
        "vkernel.call" | "call" => {
            let value = parse_value(payload)?;
            let request: CallPayload = serde_json::from_value(value).map_err(|error| {
                CoreError::kernel("BAD_REQUEST", format!("parse call payload: {error}"))
            })?;
            let id = resolve_target(None, None, target_hint, kernel)?;
            let bytes = match (request.payload, request.payload_hex) {
                (Some(text), _) => text.into_bytes(),
                (None, Some(hex)) => hex_decode(&hex).map_err(|error| {
                    CoreError::kernel("BAD_REQUEST", format!("invalid payload hex: {error}"))
                })?,
                (None, None) => Vec::new(),
            };
            let rpc = clevis_rpc::RpcRequest {
                version: clevis_rpc::RPC_VERSION,
                id: 1,
                service: request.service,
                method: request.method,
                payload: bytes,
            };
            let response = kernel.invoke_in_vkernel(&id, &request.caller, rpc)?;
            if !response.ok {
                let error = response.error.unwrap_or_else(|| {
                    clevis_rpc::RpcError::new("RPC_ERROR", "plugin invocation failed")
                });
                return Err(CoreError::kernel(error.code, error.message));
            }
            serde_json::to_vec(&json!({
                "ok": true,
                "bytes": response.payload.len(),
                "payload": String::from_utf8_lossy(&response.payload),
                "payload_hex": hex_encode(&response.payload),
            }))
            .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
        }
        other => Err(CoreError::kernel(
            "UNKNOWN_CONTROL_METHOD",
            format!("unknown kernel control method: {other}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{handle_control, migrate_data_dir_for_profile};
    use clevis_kernel_api::VKernelId;
    use clevis_repo::profile::try_lock_data_dir;
    use clevis_repo::profile::{init_profile, open_profile};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "clevis-p5-control-{name}-{}-{nanos}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn compat_harness() -> (PathBuf, std::sync::Arc<crate::Kernel>) {
        let root = temp_root("kernel-compat");
        let harness = crate::KernelHarness::init_profile(root.join("cfg"), root.join("data"))
            .expect("init kernel harness");
        (root, harness.kernel().clone())
    }

    #[test]
    fn kernel_compat_snapshot_audit_config_and_unsupported_methods() {
        let (root, kernel) = compat_harness();
        let default_id = VKernelId::parse("default").unwrap();
        let alpha_id = VKernelId::parse("alpha").unwrap();
        for (id, name) in [(&default_id, "Default"), (&alpha_id, "Alpha")] {
            handle_control(
                &kernel,
                None,
                "cli",
                "vkernel.create",
                serde_json::to_string(&json!({"id": id.as_str(), "display_name": name}))
                    .unwrap()
                    .as_bytes(),
            )
            .unwrap();
        }

        // With target_hint=None (V1 frames after switch) config targets current v-kernel.
        handle_control(
            &kernel,
            None,
            "cli",
            "vkernel.switch",
            b"{\"id\":\"alpha\"}",
        )
        .unwrap();
        let set_out = handle_control(
            &kernel,
            None,
            "cli",
            "config.set",
            b"{\"plugin_id\":\"demo-plugin\",\"config\":\"{\\\"k\\\":1}\"}",
        )
        .unwrap();
        let set_val: serde_json::Value = serde_json::from_slice(&set_out).unwrap();
        assert_eq!(set_val["ok"], json!(true));

        let get_alpha = handle_control(
            &kernel,
            None,
            "cli",
            "config.get",
            b"{\"plugin_id\":\"demo-plugin\"}",
        )
        .unwrap();
        let get_alpha: serde_json::Value = serde_json::from_slice(&get_alpha).unwrap();
        assert_eq!(get_alpha["found"], json!(true));
        assert_eq!(get_alpha["config"], json!("{\"k\":1}"));

        // Default instance does not see alpha's config.
        handle_control(
            &kernel,
            None,
            "cli",
            "vkernel.switch",
            b"{\"id\":\"default\"}",
        )
        .unwrap();
        let get_default = handle_control(
            &kernel,
            None,
            "cli",
            "config.get",
            b"{\"plugin_id\":\"demo-plugin\"}",
        )
        .unwrap();
        let get_default: serde_json::Value = serde_json::from_slice(&get_default).unwrap();
        assert_eq!(get_default["found"], json!(false));

        for method in ["snapshot.current", "status"] {
            let snap = handle_control(&kernel, None, "cli", method, b"{}").unwrap();
            let snap: serde_json::Value = serde_json::from_slice(&snap).unwrap();
            assert_eq!(snap["backend"], json!("kernel"));
            assert!(snap["plugins"].is_array());
        }

        let audit = handle_control(&kernel, None, "cli", "audit.list", b"{\"limit\":10}").unwrap();
        let audit: serde_json::Value = serde_json::from_slice(&audit).unwrap();
        let events = audit["events"].as_array().unwrap();
        assert!(
            events.len() >= 2,
            "expected audit events from instance creation: {audit}"
        );
        let some_action = events[0]["action"].as_str().unwrap().to_string();
        let positive = handle_control(
            &kernel,
            None,
            "cli",
            "audit.list",
            json!({"limit": 20, "action": some_action})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let positive: serde_json::Value = serde_json::from_slice(&positive).unwrap();
        let matched = positive["events"].as_array().unwrap();
        assert!(!matched.is_empty());
        assert!(matched.iter().all(|e| e["action"] == json!(some_action)));
        let filtered = handle_control(
            &kernel,
            None,
            "cli",
            "audit.list",
            b"{\"limit\":10,\"action\":\"no-such-action-xyz\"}",
        )
        .unwrap();
        let filtered: serde_json::Value = serde_json::from_slice(&filtered).unwrap();
        assert_eq!(filtered["events"].as_array().map(Vec::len), Some(0));

        let launch = handle_control(&kernel, None, "cli", "launch.entries", b"{}").unwrap();
        let launch: serde_json::Value = serde_json::from_slice(&launch).unwrap();
        assert_eq!(launch["entries"].as_array().map(Vec::len), Some(0));

        let err = handle_control(
            &kernel,
            None,
            "cli",
            "plugin.disable",
            b"{\"plugin_id\":\"x\"}",
        )
        .unwrap_err();
        assert_eq!(err.kernel_code(), Some("NOT_SUPPORTED"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn data_dir_migration_helper_copies_verifies_switches_atomically_and_retains_old() {
        let temp = temp_root("migrate");
        let config_root = temp.join("config");
        let old_data = temp.join("old-data");
        let new_data = temp.join("new-data");
        let profile = init_profile(Some(&config_root), None, &old_data).unwrap();
        fs::create_dir_all(old_data.join("kernel/meta")).unwrap();
        fs::write(old_data.join("kernel/meta/marker.txt"), b"migrate-marker").unwrap();

        let outcome = migrate_data_dir_for_profile(&profile, &new_data).unwrap();
        assert!(outcome.old_data_dir_retained);
        assert_eq!(outcome.new_data_dir, new_data.to_string_lossy());
        assert_eq!(
            fs::read(new_data.join("kernel/meta/marker.txt")).unwrap(),
            b"migrate-marker"
        );
        assert_eq!(
            fs::read(old_data.join("kernel/meta/marker.txt")).unwrap(),
            b"migrate-marker",
            "old data_dir must be retained as backup"
        );
        let reopened = open_profile(Some(&config_root), None).unwrap();
        assert_eq!(reopened.data_dir, new_data);

        assert_eq!(
            migrate_data_dir_for_profile(&reopened, &new_data)
                .unwrap_err()
                .code,
            "DATA_DIR_SAME_AS_CURRENT"
        );
        assert_eq!(
            migrate_data_dir_for_profile(&reopened, &new_data.join("nested"))
                .unwrap_err()
                .code,
            "DATA_DIR_OVERLAPS_CURRENT"
        );
        let inside_config = config_root.join("inside-data");
        assert_eq!(
            migrate_data_dir_for_profile(&reopened, &inside_config)
                .unwrap_err()
                .code,
            "DATA_DIR_INSIDE_CONFIG_ROOT"
        );
        let occupied = temp.join("occupied");
        fs::create_dir_all(&occupied).unwrap();
        fs::write(occupied.join("junk"), b"x").unwrap();
        assert_eq!(
            migrate_data_dir_for_profile(&reopened, &occupied)
                .unwrap_err()
                .code,
            "DATA_DIR_NOT_EMPTY"
        );
        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn data_dir_migration_helper_requires_stopped_host_when_kernel_lock_is_held() {
        let temp = temp_root("locked");
        let config_root = temp.join("config");
        let old_data = temp.join("old-data");
        let new_data = temp.join("new-data");
        let profile = init_profile(Some(&config_root), None, &old_data).unwrap();
        let lock = try_lock_data_dir(&old_data).unwrap().unwrap();

        let error = migrate_data_dir_for_profile(&profile, &new_data).unwrap_err();
        assert_eq!(error.code, "DATA_DIR_CHANGE_REQUIRES_STOP");
        let reopened = open_profile(Some(&config_root), None).unwrap();
        assert_eq!(reopened.data_dir, old_data);
        assert!(!new_data.exists());

        drop(lock);
        let _ = fs::remove_dir_all(temp);
    }
}

fn display_mount_path(mount: Option<&str>, plugin_id: &str) -> String {
    let trimmed = mount.unwrap_or("").trim().trim_matches('/');
    if trimmed.is_empty() {
        format!("/{plugin_id}")
    } else {
        format!("/{trimmed}")
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct ScopeLookup {
    vkernel: Option<String>,
    scope: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct ScopeSetRequest {
    vkernel: Option<String>,
    scope: String,
    required_trust: Option<String>,
    default_grants: Option<Vec<String>>,
    execution: Option<String>,
}
