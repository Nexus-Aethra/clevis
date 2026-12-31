use clevis_kernel_api::{ColumnSpec, VKernelId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::meta::{read_json_file, write_json_file};

pub(crate) const MAPPING_FORMAT_VERSION: u32 = 1;
const MAPPING_META_CODE: &str = "KERNEL_MAPPING_CORRUPT";

/// Kernel metadata only: maps logical objects to opaque store/table names.
/// It contains no plugin state/config/business row values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoreInfo {
    pub engine: String,
    pub state: String,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstoned_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoreBinding {
    pub store_uid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TableBinding {
    pub vk_id: String,
    pub namespace: String,
    pub logical_table: String,
    pub store_uid: String,
    pub physical_table: String,
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<ColumnSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PathBinding {
    pub vk_id: String,
    pub path_prefix: String,
    pub namespace: String,
    pub store_uid: String,
    pub physical_table: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlobBinding {
    pub vk_id: String,
    pub key: String,
    pub blob_uid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct TombstonedBlob {
    pub store_uid: String,
    pub blob_uid: String,
    pub vk_id: String,
    pub tombstoned_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MappingRegistry {
    pub format_version: u32,
    pub next_store_seq: u64,
    pub next_table_seq: u64,
    pub next_path_seq: u64,
    pub next_blob_seq: u64,
    pub stores: BTreeMap<String, StoreInfo>,
    pub vkernel_store_bindings: BTreeMap<String, StoreBinding>,
    pub logical_table_bindings: Vec<TableBinding>,
    pub path_namespaces: Vec<PathBinding>,
    pub blob_bindings: Vec<BlobBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tombstoned_blobs: Vec<TombstonedBlob>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity_sha256: Option<String>,
}

impl Default for MappingRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn mapping_error(message: impl Into<String>) -> super::super::CoreError {
    super::super::CoreError::kernel(MAPPING_META_CODE, message)
}

impl MappingRegistry {
    pub fn new() -> Self {
        Self {
            format_version: MAPPING_FORMAT_VERSION,
            next_store_seq: 0,
            next_table_seq: 0,
            next_path_seq: 0,
            next_blob_seq: 0,
            stores: BTreeMap::new(),
            vkernel_store_bindings: BTreeMap::new(),
            logical_table_bindings: Vec::new(),
            path_namespaces: Vec::new(),
            blob_bindings: Vec::new(),
            tombstoned_blobs: Vec::new(),
            integrity_sha256: None,
        }
    }

    fn compute_integrity(&self) -> Result<String, super::super::CoreError> {
        let mut copy = self.clone();
        copy.integrity_sha256 = None;
        let bytes = serde_json::to_vec(&copy)
            .map_err(|error| mapping_error(format!("encode mapping integrity payload: {error}")))?;
        Ok(clevis_trust::hex_encode(&clevis_trust::sha256_bytes(
            &bytes,
        )))
    }

    pub fn load(path: &Path) -> Result<Self, super::super::CoreError> {
        let mapping: Option<Self> = read_json_file(path, MAPPING_META_CODE, 16 * 1024 * 1024)?;
        match mapping {
            Some(mapping) => Self::from_bytes_values(mapping),
            None => Ok(Self::new()),
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, super::super::CoreError> {
        let mapping: Self = serde_json::from_slice(bytes)
            .map_err(|error| mapping_error(format!("parse mapping metadata: {error}")))?;
        Self::from_bytes_values(mapping)
    }

    fn from_bytes_values(mapping: Self) -> Result<Self, super::super::CoreError> {
        if let Some(expected) = &mapping.integrity_sha256 {
            let actual = mapping.compute_integrity()?;
            if expected != &actual {
                return Err(mapping_error(
                    "mapping integrity checksum mismatch; refusing to use corrupt mapping",
                ));
            }
        }
        mapping.validate()?;
        Ok(mapping)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, super::super::CoreError> {
        self.validate()?;
        let mut copy = self.clone();
        copy.integrity_sha256 = Some(self.compute_integrity()?);
        serde_json::to_vec(&copy)
            .map_err(|error| mapping_error(format!("encode mapping metadata: {error}")))
    }

    #[allow(dead_code)]
    pub fn save(&self, path: &Path) -> Result<(), super::super::CoreError> {
        self.validate()?;
        let mut copy = self.clone();
        copy.integrity_sha256 = Some(self.compute_integrity()?);
        write_json_file(path, &copy, "KERNEL_MAPPING_WRITE_FAILED")
    }

    pub fn validate(&self) -> Result<(), super::super::CoreError> {
        if self.format_version != MAPPING_FORMAT_VERSION {
            return Err(super::super::CoreError::kernel(
                "DATA_DIR_FORMAT_UNSUPPORTED",
                format!(
                    "mapping format_version {} is unsupported (expected {})",
                    self.format_version, MAPPING_FORMAT_VERSION
                ),
            ));
        }
        for (uid, info) in &self.stores {
            if uid.is_empty()
                || uid.len() > 96
                || !uid
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(mapping_error(
                    "mapping contains an invalid store identifier",
                ));
            }
            if uid == super::control_store::KERNEL_CONTROL_STORE_UID {
                return Err(mapping_error(
                    "mapping must not reference the reserved kernel control store",
                ));
            }
            if info.engine.is_empty() || info.state.is_empty() {
                return Err(mapping_error("mapping store entry is incomplete"));
            }
            if !matches!(info.state.as_str(), "active" | "tombstoned") {
                return Err(mapping_error("mapping store state is invalid"));
            }
        }
        for (vk, binding) in &self.vkernel_store_bindings {
            if vk.is_empty() {
                return Err(mapping_error("mapping contains an empty v-kernel binding"));
            }
            match self.stores.get(&binding.store_uid) {
                Some(info) if info.state == "active" => {}
                Some(_) => {
                    return Err(mapping_error(format!(
                        "v-kernel {vk} binding references a non-active store"
                    )))
                }
                None => {
                    return Err(mapping_error(format!(
                        "v-kernel {vk} binding references unknown store"
                    )))
                }
            }
        }
        let mut seen_tables = BTreeSet::new();
        let mut physical_tables = BTreeSet::new();
        for binding in &self.logical_table_bindings {
            if binding.vk_id.is_empty()
                || binding.namespace.is_empty()
                || binding.logical_table.is_empty()
                || binding.physical_table.is_empty()
            {
                return Err(mapping_error(
                    "mapping contains an incomplete table binding",
                ));
            }
            if !self.stores.contains_key(&binding.store_uid) {
                return Err(mapping_error("table binding references unknown store"));
            }
            expected_store(self, &binding.vk_id, &binding.store_uid)?;
            if !seen_tables.insert((
                binding.vk_id.clone(),
                binding.namespace.clone(),
                binding.logical_table.clone(),
            )) {
                return Err(mapping_error(
                    "mapping contains a duplicate logical table binding",
                ));
            }
            if !physical_tables.insert(binding.physical_table.clone()) {
                return Err(mapping_error(
                    "mapping contains a duplicate physical table binding",
                ));
            }
        }
        for binding in &self.path_namespaces {
            if binding.vk_id.is_empty()
                || binding.path_prefix.is_empty()
                || binding.namespace.is_empty()
                || binding.physical_table.is_empty()
            {
                return Err(mapping_error("mapping contains an incomplete path binding"));
            }
            if !self.stores.contains_key(&binding.store_uid) {
                return Err(mapping_error("path binding references unknown store"));
            }
            expected_store(self, &binding.vk_id, &binding.store_uid)?;
            if !physical_tables.insert(binding.physical_table.clone()) {
                return Err(mapping_error(
                    "mapping contains a duplicate physical table binding",
                ));
            }
        }
        let mut seen_paths = BTreeSet::new();
        for binding in &self.path_namespaces {
            if !seen_paths.insert((binding.vk_id.clone(), binding.path_prefix.clone())) {
                return Err(mapping_error("mapping contains a duplicate path binding"));
            }
        }
        let mut seen_blobs = BTreeSet::new();
        for binding in &self.blob_bindings {
            if binding.vk_id.is_empty() || binding.key.is_empty() || binding.blob_uid.is_empty() {
                return Err(mapping_error("mapping contains an incomplete blob binding"));
            }
            if !self.vkernel_store_bindings.contains_key(&binding.vk_id) {
                return Err(mapping_error("blob binding belongs to an unknown v-kernel"));
            }
            if !seen_blobs.insert(binding.blob_uid.clone()) {
                return Err(mapping_error("mapping contains a duplicate blob binding"));
            }
        }
        for blob in &self.tombstoned_blobs {
            if blob.blob_uid.is_empty() || !self.stores.contains_key(&blob.store_uid) {
                return Err(mapping_error("tombstoned blob references an unknown store"));
            }
        }
        Ok(())
    }

    pub fn allocate_store(&mut self, now_ms: u64) -> String {
        loop {
            self.next_store_seq = self.next_store_seq.saturating_add(1);
            let uid = format!("store-{:08x}", self.next_store_seq);
            if self.stores.contains_key(&uid) {
                continue;
            }
            self.stores.insert(
                uid.clone(),
                StoreInfo {
                    engine: "nexusdb".to_string(),
                    state: "active".to_string(),
                    created_at_ms: now_ms,
                    tombstoned_at_ms: None,
                },
            );
            return uid;
        }
    }

    pub fn allocate_physical_table(&mut self) -> String {
        self.next_table_seq = self.next_table_seq.saturating_add(1);
        format!("t_{:08x}", self.next_table_seq)
    }

    pub fn allocate_path_namespace(&mut self) -> String {
        self.next_path_seq = self.next_path_seq.saturating_add(1);
        format!("ns_{:08x}", self.next_path_seq)
    }

    pub fn allocate_blob(&mut self) -> String {
        self.next_blob_seq = self.next_blob_seq.saturating_add(1);
        format!("blob-{:08x}", self.next_blob_seq)
    }

    pub fn store_binding(&self, vk_id: &str) -> Option<&StoreBinding> {
        self.vkernel_store_bindings.get(vk_id)
    }

    pub fn find_table(
        &self,
        vk_id: &VKernelId,
        namespace: &str,
        logical_table: &str,
    ) -> Option<TableBinding> {
        self.logical_table_bindings
            .iter()
            .find(|binding| {
                binding.vk_id == vk_id.as_str()
                    && binding.namespace == namespace
                    && binding.logical_table == logical_table
            })
            .cloned()
    }

    pub fn find_table_mut(
        &mut self,
        vk_id: &str,
        namespace: &str,
        logical_table: &str,
    ) -> Option<&mut TableBinding> {
        self.logical_table_bindings.iter_mut().find(|binding| {
            binding.vk_id == vk_id
                && binding.namespace == namespace
                && binding.logical_table == logical_table
        })
    }

    pub fn find_path(&self, vk_id: &VKernelId, normalized_path: &str) -> Option<PathBinding> {
        self.path_namespaces
            .iter()
            .find(|binding| {
                binding.vk_id == vk_id.as_str() && binding.path_prefix == normalized_path
            })
            .cloned()
    }

    pub fn find_blob(&self, vk_id: &VKernelId, key: &str) -> Option<BlobBinding> {
        self.blob_bindings
            .iter()
            .find(|binding| binding.vk_id == vk_id.as_str() && binding.key == key)
            .cloned()
    }
}

fn expected_store(
    mapping: &MappingRegistry,
    vk_id: &str,
    store_uid: &str,
) -> Result<(), super::super::CoreError> {
    let Some(binding) = mapping.vkernel_store_bindings.get(vk_id) else {
        return Err(mapping_error(format!(
            "mapping object references v-kernel {vk_id} without a store binding"
        )));
    };
    if binding.store_uid != store_uid {
        return Err(mapping_error(format!(
            "mapping object store disagrees with v-kernel {vk_id} binding"
        )));
    }
    Ok(())
}
