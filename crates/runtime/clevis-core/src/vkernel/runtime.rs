use clevis_kernel_api::VKernelId;
use std::collections::HashMap;
use std::sync::Arc;

use crate::runtime::Runtime;

use super::virtual_plugins::VirtualPluginMeta;

/// Metadata for one kernel-provisioned virtual plugin loaded into a v-kernel
/// runtime (bootstrap bridge, artifact-backed common plugin, or handler-backed
/// kernel service facade). Used by the control-plane plugin tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VKernelVirtualPlugin {
    pub id: String,
    pub mount: String,
    pub layer: String,
    pub trust_class: String,
    pub origin: String,
    pub backing: String,
}

impl From<VirtualPluginMeta> for VKernelVirtualPlugin {
    fn from(meta: VirtualPluginMeta) -> Self {
        Self {
            id: meta.id,
            mount: meta.mount,
            layer: meta.layer,
            trust_class: meta.trust_class,
            origin: meta.origin,
            backing: meta.backing,
        }
    }
}

/// One running v-kernel execution surface. Its `Runtime` has independent
/// routes, permission table, plugin instance pools/generations, task/stream/
/// event tables and mount map; its state/config access is routed through the
/// kernel data broker via `KernelMappedStateStore`.
pub struct VKernelRuntime {
    pub(crate) runtime: Arc<Runtime>,
    pub vk_id: VKernelId,
    pub started_at_ms: u64,
    pub plugins: Vec<String>,
    pub mounts: HashMap<String, String>,
    pub virtual_plugins: Vec<VKernelVirtualPlugin>,
}
