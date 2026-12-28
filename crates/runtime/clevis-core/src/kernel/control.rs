use clevis_kernel_api::{KernelDataOp, KernelDataRequest, VKernelId};
use clevis_rpc::{
    VKernelConfigRequest, VKernelConfigResponse, VKernelCreateRequest, VKernelCurrentResponse,
    VKernelGrantRequest, VKernelGrantResponse,
};
use clevis_trust::{hex_decode, hex_encode};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use super::context::{CallOrigin, KernelCallContext};
use super::{Kernel, VKernelSpec};
use crate::CoreError;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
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

fn default_caller() -> String {
    "cli".into()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct KernelGcPayload {
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    grace_ms: Option<u64>,
    #[serde(default)]
    retain: Option<u64>,
    #[serde(default)]
    repo: Option<bool>,
    #[serde(default)]
    data: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VKernelBackupRequest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    vkernel: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VKernelRestoreRequest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    vkernel: Option<String>,
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VKernelUpgradeRequest {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    vkernel: Option<String>,
    #[serde(default)]
    revision: Option<u64>,
    #[serde(default)]
    plugins: Option<Vec<String>>,
}

fn parse_value(payload: &[u8]) -> Result<Value, CoreError> {
    if payload.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_slice(payload).map_err(|error| {
        CoreError::kernel("BAD_REQUEST", format!("parse control payload: {error}"))
    })
}

fn object_field_string(value: &Value, names: &[&str]) -> Result<Option<String>, CoreError> {
    let object = value
        .as_object()
        .ok_or_else(|| CoreError::kernel("BAD_REQUEST", "control payload must be a JSON object"))?;
    for name in names {
        if let Some(field) = object.get(*name) {
            if field.is_null() {
                continue;
            }
            return field
                .as_str()
                .map(|text| Some(text.to_string()))
                .ok_or_else(|| {
                    CoreError::kernel("BAD_REQUEST", format!("field {name} must be a string"))
                });
        }
    }
    Ok(None)
}

fn object_field_bool(value: &Value, name: &str) -> Result<Option<bool>, CoreError> {
    let Some(field) = value.get(name) else {
        return Ok(None);
    };
    if field.is_null() {
        return Ok(None);
    }
    field
        .as_bool()
        .map(Some)
        .ok_or_else(|| CoreError::kernel("BAD_REQUEST", format!("field {name} must be a boolean")))
}

fn resolve_target(
    payload_id: Option<&str>,
    payload_vkernel: Option<&str>,
    target_hint: Option<&VKernelId>,
    kernel: &Kernel,
) -> Result<VKernelId, CoreError> {
    if let Some(id) = payload_id.or(payload_vkernel) {
        return VKernelId::parse(id).map_err(|error| {
            CoreError::kernel(
                "VKERNEL_ID_INVALID",
                format!("invalid v-kernel id {id:?}: {error}"),
            )
        });
    }
    if let Some(hint) = target_hint {
        return Ok(hint.clone());
    }
    let current = kernel.current_vkernel();
    VKernelId::parse(&current).map_err(|error| {
        CoreError::kernel(
            "VKERNEL_ID_INVALID",
            format!("current v-kernel id {current:?} is invalid: {error}"),
        )
    })
}

fn clevis_core_summary(plan: &super::DataGcPlan) -> Value {
    let summary = super::DataGcSummary::from(plan);
    json!({
        "dry_run": summary.dry_run,
        "grace_ms": summary.grace_ms,
        "removed_stores": summary.removed_stores,
        "removed_blobs": summary.removed_blobs,
        "skipped_grace_stores": summary.skipped_grace_stores,
        "referenced_stores": summary.referenced_stores,
    })
}

fn action_response(
    kernel: &Kernel,
    id: &VKernelId,
    purged_data: Option<bool>,
) -> Result<Vec<u8>, CoreError> {
    let info = kernel.vkernel_info(id)?;
    let mut value = json!({
        "ok": true,
        "vkernel": id.as_str(),
        "info": info,
    });
    if let Some(purged) = purged_data {
        value["purged_data"] = json!(purged);
    }
    serde_json::to_vec(&value).map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
}

fn execute_in_caller(
    kernel: &Kernel,
    vk_id: &VKernelId,
    caller_plugin_id: &str,
    op: KernelDataOp,
    detail: Option<&str>,
) -> Result<Option<Vec<u8>>, CoreError> {
    let request = KernelDataRequest::new(kernel.core.next_request_id(), op);
    let ctx = KernelCallContext {
        vk_id: vk_id.clone(),
        caller_plugin_id: caller_plugin_id.to_string(),
        mount: None,
        origin: CallOrigin::Control,
    };
    let response = kernel.execute_data_request_with_detail(&ctx, request, detail);
    if response.ok {
        Ok(response.payload)
    } else {
        let error = response.error.unwrap_or_else(|| {
            clevis_kernel_api::DataError::new(
                clevis_kernel_api::DataErrorCode::Engine,
                "kernel data operation failed",
            )
        });
        Err(CoreError::kernel(error.code.as_str(), error.message))
    }
}

/// Migrates the profile's data_dir using the same validated copy+verify+atomic
/// switch path as `clevis data-dir migrate` (old data_dir is retained).
pub(crate) fn migrate_data_dir_for_profile(
    profile: &clevis_repo::profile::Profile,
    new_data_dir: &std::path::Path,
) -> Result<clevis_repo::profile::MigrationOutcome, clevis_repo::profile::ProfileError> {
    let standard_config_file = profile.config_root.join(clevis_repo::CONFIG_FILE_NAME);
    if profile.config_file == standard_config_file {
        clevis_repo::profile::migrate_profile(Some(&profile.config_root), None, new_data_dir)
    } else {
        clevis_repo::profile::migrate_profile(None, Some(&profile.config_file), new_data_dir)
    }
}

fn profile_error_to_core(error: clevis_repo::profile::ProfileError) -> CoreError {
    CoreError::kernel(error.code, error.message)
}

/// Handles kernel/v-kernel control methods (JSON payloads). The same handler
/// is used by the headless control socket and direct tests.
pub fn handle_control(
    kernel: &Arc<Kernel>,
    target_hint: Option<&VKernelId>,
    actor: &str,
    method: &str,
    payload: &[u8],
) -> Result<Vec<u8>, CoreError> {
    let normalized_method = method
        .strip_prefix("instance.")
        .map(|rest| format!("vkernel.{rest}"));
    let method = normalized_method.as_deref().unwrap_or(method);

    match method {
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
                }));
            }
            serde_json::to_vec(&json!({
                "format_version": clevis_rpc::KERNEL_CONTROL_FORMAT_VERSION,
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
    use super::migrate_data_dir_for_profile;
    use clevis_repo::profile::try_lock_data_dir;
    use clevis_repo::profile::{init_profile, open_profile};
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
