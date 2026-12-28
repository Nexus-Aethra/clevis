//! Payload parsing and response helpers for the kernel control dispatcher.

use clevis_kernel_api::{KernelDataOp, KernelDataRequest, VKernelId};
use serde::Deserialize;
use serde_json::{json, Value};

use super::super::context::{CallOrigin, KernelCallContext};
use super::super::Kernel;
use crate::CoreError;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CallPayload {
    pub(super) service: String,
    pub(super) method: String,
    #[serde(default)]
    pub(super) payload: Option<String>,
    #[serde(default)]
    pub(super) payload_hex: Option<String>,
    #[serde(default = "default_caller")]
    pub(super) caller: String,
}

pub(super) fn default_caller() -> String {
    "cli".into()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KernelGcPayload {
    #[serde(default)]
    pub(super) dry_run: Option<bool>,
    #[serde(default)]
    pub(super) grace_ms: Option<u64>,
    #[serde(default)]
    pub(super) retain: Option<u64>,
    #[serde(default)]
    pub(super) repo: Option<bool>,
    #[serde(default)]
    pub(super) data: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VKernelBackupRequest {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) vkernel: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VKernelRestoreRequest {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) vkernel: Option<String>,
    pub(super) path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VKernelUpgradeRequest {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) vkernel: Option<String>,
    #[serde(default)]
    pub(super) revision: Option<u64>,
    #[serde(default)]
    pub(super) plugins: Option<Vec<String>>,
}

pub(super) fn parse_value(payload: &[u8]) -> Result<Value, CoreError> {
    if payload.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_slice(payload).map_err(|error| {
        CoreError::kernel("BAD_REQUEST", format!("parse control payload: {error}"))
    })
}

pub(super) fn object_field_string(
    value: &Value,
    names: &[&str],
) -> Result<Option<String>, CoreError> {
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

pub(super) fn object_field_bool(value: &Value, name: &str) -> Result<Option<bool>, CoreError> {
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

pub(super) fn resolve_target(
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

pub(super) fn clevis_core_summary(plan: &super::super::DataGcPlan) -> Value {
    let summary = super::super::DataGcSummary::from(plan);
    json!({
        "dry_run": summary.dry_run,
        "grace_ms": summary.grace_ms,
        "removed_stores": summary.removed_stores,
        "removed_blobs": summary.removed_blobs,
        "skipped_grace_stores": summary.skipped_grace_stores,
        "referenced_stores": summary.referenced_stores,
    })
}

pub(super) fn action_response(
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

pub(super) fn execute_in_caller(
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
pub(super) fn migrate_data_dir_for_profile(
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

pub(super) fn profile_error_to_core(error: clevis_repo::profile::ProfileError) -> CoreError {
    CoreError::kernel(error.code, error.message)
}
