use clevis_kernel_api::{ColumnSpec, VKernelId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
}

impl Default for MappingRegistry {
    fn default() -> Self {
        Self::new()
    }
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
        }
    }

    pub fn load(path: &Path) -> Result<Self, super::super::CoreError> {
        let mapping: Option<Self> = read_json_file(path, MAPPING_META_CODE, 16 * 1024 * 1024)?;
        let mapping = mapping.unwrap_or_else(Self::new);
        mapping.validate()?;
        Ok(mapping)
    }

    pub fn save(&self, path: &Path) -> Result<(), super::super::CoreError> {
        write_json_file(path, self, "KERNEL_MAPPING_WRITE_FAILED")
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
        for (vk, binding) in &self.vkernel_store_bindings {
            if !self.stores.contains_key(&binding.store_uid) {
                return Err(super::super::CoreError::kernel(
                    MAPPING_META_CODE,
                    format!("v-kernel {vk} binding references unknown store"),
                ));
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
                    engine: "minimal-kv-p3".to_string(),
                    state: "active".to_string(),
                    created_at_ms: now_ms,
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
