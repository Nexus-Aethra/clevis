//! Settings surfaces for the instance tree (`core`), the standalone plugin
//! repository page (`repo`) and data location (`data`).
//!
//! Data comes from the kernel control plane through the UI worker:
//! `vkernel.list`, `vkernel.plugins`, `kernel.plugins`, `kernel.repo_catalog`,
//! `data_dir.show`. Mutations go through `vkernel.*` / `data_dir.migrate`.

mod data;
mod explorer;
mod panels;
#[cfg(test)]
mod tests;
mod tree;
mod ui;
mod vkernels;

pub use data::data_location_surface;
pub use explorer::{
    create_vkernel_surface, instance_selector_surface, instance_tree_surface, repo_browser_surface,
};

use clevis_rpc::{VKernelListResponse, VKernelPluginTreeResponse};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::OnceLock;

pub const DATA_SETTINGS_CATEGORY: &str = "data";
pub const REPO_SETTINGS_CATEGORY: &str = "repo";

/// View mode for the selected instance's plugin tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TreeViewMode {
    #[default]
    Folders,
    Tree,
}

/// Density of plugin rows inside the instance tree body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TreeDensity {
    #[default]
    Brief,
    Detailed,
}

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
    pub repo: Option<RepoCatalogResponse>,
    pub repo_error: Option<String>,
    /// Plugin tree for the instance currently selected in the Core sidebar.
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

/// Selectable v-kernel plugin entry. `kernel.plugins` returns v-kernel layer
/// plugins; layer and mount path are included for folder grouping.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelPluginOption {
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub mount: String,
}

/// Kernel repository catalog snapshot for the Plugin repo folder browser.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RepoCatalogResponse {
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub initialized: bool,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub package_entries: usize,
    #[serde(default)]
    pub catalog_plugins: usize,
    #[serde(default)]
    pub plugins: Vec<RepoPluginOption>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RepoPluginOption {
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub mount: String,
    #[serde(default)]
    pub trust_class: String,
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
