use clevis_kernel_api::VKernelId;
use clevis_rpc::PermissionStore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::fsutil::atomic_write;
use crate::CoreError;

pub const KERNEL_META_FORMAT_VERSION: u32 = 1;
pub const VKERNEL_RECORD_FORMAT_VERSION: u32 = 1;

/// Pinned kernel-public service artifact identity (design §4.4 / §6).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct KernelServicePin {
    pub version: String,
    pub layer: String,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub interface_hash: String,
    pub state_schema: u32,
    pub trust_class: String,
    pub api_version: u32,
}

/// Kernel base metadata. Only control fields; plugin state/config never here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct KernelMeta {
    pub format_version: u32,
    pub base_revision: u64,
    /// Enabled kernel-public service ids.
    pub kernel_services: Vec<String>,
    /// Pinned identity of each enabled kernel-public service artifact.
    #[serde(default)]
    pub service_pins: BTreeMap<String, KernelServicePin>,
}

impl KernelMeta {
    pub fn new(services: Vec<String>) -> Self {
        Self {
            format_version: KERNEL_META_FORMAT_VERSION,
            base_revision: 0,
            kernel_services: services,
            service_pins: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct VKernelPin {
    pub layer: String,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub interface_hash: String,
    pub state_schema: u32,
    pub trust_class: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoreBindingRef {
    pub store_uid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct VKernelRollback {
    pub pins: BTreeMap<String, VKernelPin>,
    pub plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_revision: Option<u64>,
}

/// Control metadata for one v-kernel (design §2.4). Contains no plugin
/// config/state/business values; those live only in the opaque physical store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct VKernelRecord {
    pub format_version: u32,
    pub id: String,
    pub display_name: String,
    pub enabled: bool,
    pub kernel_base_revision: u64,
    pub kernel_services: Vec<String>,
    pub plugins: Vec<String>,
    pub pins: BTreeMap<String, VKernelPin>,
    pub store_binding: StoreBindingRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<VKernelRollback>,
}

impl VKernelRecord {
    pub fn vk_id(&self) -> Result<VKernelId, CoreError> {
        VKernelId::parse(&self.id).map_err(|error| {
            CoreError::kernel(
                "KERNEL_META_CORRUPT",
                format!("invalid v-kernel id {:?}: {error}", self.id),
            )
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct CurrentMeta {
    pub format_version: u32,
    pub vkernel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrantsMeta {
    pub format_version: u32,
    pub vkernels: BTreeMap<String, PermissionStore>,
}

impl Default for GrantsMeta {
    fn default() -> Self {
        Self {
            format_version: KERNEL_META_FORMAT_VERSION,
            vkernels: BTreeMap::new(),
        }
    }
}

pub(crate) fn read_json_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    code: &str,
    limit: u64,
) -> Result<Option<T>, CoreError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CoreError::kernel(
                code,
                format!("stat {}: {error}", path.display()),
            ))
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(CoreError::kernel(
            code,
            format!("{} must be a regular file", path.display()),
        ));
    }
    if meta.len() > limit {
        return Err(CoreError::kernel(
            code,
            format!("{} is too large ({} bytes)", path.display(), meta.len()),
        ));
    }
    let bytes = fs::read(path)
        .map_err(|error| CoreError::kernel(code, format!("read {}: {error}", path.display())))?;
    let value = serde_json::from_slice(&bytes)
        .map_err(|error| CoreError::kernel(code, format!("parse {}: {error}", path.display())))?;
    Ok(Some(value))
}

pub(crate) fn write_json_file<T: serde::Serialize>(
    path: &Path,
    value: &T,
    code: &str,
) -> Result<(), CoreError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| CoreError::kernel(code, format!("encode {}: {error}", path.display())))?;
    bytes.push(b'\n');
    atomic_write(path, &bytes).map_err(|error| CoreError::kernel(code, error))
}
