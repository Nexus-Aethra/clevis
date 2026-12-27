use clevis_kernel_api::VKernelId;
use std::collections::HashMap;
use std::sync::Arc;

use crate::runtime::Runtime;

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
}
