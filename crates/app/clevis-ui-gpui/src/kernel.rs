//! Kernel settings pages: Kernel (v-kernel list control), Core instances and Data location.
//!
//! All data comes from the kernel control plane through the UI worker:
//! `vkernel.list`, `vkernel.plugins`, `kernel.services`, `kernel.plugins`,
//! `data_dir.show`. Mutations go through `AdminAction` to `vkernel.*` / `data_dir.migrate`.

mod data;
mod instances;
mod page;
mod panels;
#[cfg(test)]
mod tests;
mod tree;
mod ui;
mod vkernels;

pub use data::data_location_surface;
pub use instances::core_instances_surface;
pub use page::kernel_surface;

use clevis_rpc::{VKernelListResponse, VKernelPluginTreeResponse};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::OnceLock;

pub const KERNEL_SETTINGS_CATEGORY: &str = "kernel";
pub const DATA_SETTINGS_CATEGORY: &str = "data";

/// Complete control-plane view polled by the UI worker. Errors keep the last
/// successful payload so a transient failure never blanks the control page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KernelUiState {
    pub list: Option<VKernelListResponse>,
    pub list_error: Option<String>,
    pub services: Option<KernelServicesResponse>,
    pub services_error: Option<String>,
    pub plugins: Vec<KernelPluginOption>,
    pub plugins_error: Option<String>,
    /// Plugin tree for the instance currently selected in the Core page.
    pub plugin_tree: Option<VKernelPluginTreeResponse>,
    pub plugin_tree_error: Option<String>,
    pub data_dir: Option<DataDirInfo>,
    pub data_dir_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelServicesResponse {
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub base_revision: u64,
    #[serde(default)]
    pub services: Vec<KernelServiceView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelServiceView {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelPluginsResponse {
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub plugins: Vec<KernelPluginOption>,
}

/// Selectable v-kernel plugin entry. The kernel control plane filters this
/// list to the v-kernel layer only; kernel-public/internal entries never
/// reach the UI.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelPluginOption {
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub available: bool,
}

/// User-facing profile location view. Contains only the profile-level
/// data_dir/config paths, never store_uid or physical store paths.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DataDirInfo {
    #[serde(default)]
    pub data_dir: String,
    #[serde(default)]
    pub config_root: String,
    #[serde(default)]
    pub config_file: String,
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub root_kind: String,
    #[serde(default)]
    pub trust_policy: String,
}

#[cfg(test)]
pub static EMPTY_KERNEL_UI: OnceLock<KernelUiState> = OnceLock::new();
#[cfg(test)]
pub static EMPTY_SELECTED_PLUGINS: OnceLock<BTreeSet<String>> = OnceLock::new();

#[cfg(test)]
pub fn empty_kernel_ui() -> &'static KernelUiState {
    EMPTY_KERNEL_UI.get_or_init(KernelUiState::default)
}

#[cfg(test)]
pub fn empty_selected_plugins() -> &'static BTreeSet<String> {
    EMPTY_SELECTED_PLUGINS.get_or_init(BTreeSet::new)
}

/// Shared instance-selection fallback used by both the Core page and the UI
/// worker: explicit view selection wins, then the last inspected tree id,
/// then the active/current/first instance.
pub(crate) fn choose_instance_id(
    list: &VKernelListResponse,
    requested: Option<&str>,
    tree_id: Option<&str>,
) -> Option<String> {
    let find = |id: &str| {
        list.vkernels
            .iter()
            .find(|info| info.id == id)
            .map(|info| info.id.clone())
    };
    if let Some(id) = requested.and_then(find) {
        return Some(id);
    }
    if let Some(id) = tree_id.and_then(find) {
        return Some(id);
    }
    if let Some(info) = list
        .vkernels
        .iter()
        .find(|info| info.current && info.running)
    {
        return Some(info.id.clone());
    }
    if let Some(info) = list.vkernels.iter().find(|info| info.running) {
        return Some(info.id.clone());
    }
    if let Some(info) = list.vkernels.iter().find(|info| info.current) {
        return Some(info.id.clone());
    }
    list.vkernels.first().map(|info| info.id.clone())
}
