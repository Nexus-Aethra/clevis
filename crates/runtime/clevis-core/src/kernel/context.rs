use clevis_kernel_api::VKernelId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOrigin {
    /// HostApi v11 callback from a plugin instance (the v-kernel state/config
    /// mapping shim reports [`CallOrigin::LegacyState`]).
    HostApi,
    /// In-process test/admin VKernelClient data convenience method.
    AdminClient,
    /// Kernel control socket admin data call.
    Control,
    /// State/config mapping shim origin inside a v-kernel runtime; this tags the
    /// logical state store and is unrelated to HostApi descriptor versions.
    LegacyState,
}

/// Kernel-owned call context. Identity (v-kernel and caller plugin) is fixed
/// here before any mapping lookup; it is never read from request payload bytes.
#[derive(Debug, Clone)]
pub struct KernelCallContext {
    pub vk_id: VKernelId,
    pub caller_plugin_id: String,
    pub mount: Option<String>,
    pub origin: CallOrigin,
}

impl KernelCallContext {
    pub fn new(vk_id: VKernelId, caller_plugin_id: impl Into<String>) -> Self {
        Self {
            vk_id,
            caller_plugin_id: caller_plugin_id.into(),
            mount: None,
            origin: CallOrigin::HostApi,
        }
    }
}
