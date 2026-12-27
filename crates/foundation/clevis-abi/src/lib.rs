use std::ffi::c_void;
use std::os::raw::c_int;

/// Exact ABI layout version. The host only loads plugins built for this value.
pub const ABI_VERSION: u32 = 6;
/// Highest HostApi capability version provided by this host.
///
/// v9 appends `interfaces_list`, `gateway_invoke` and `gateway_audit` for the
/// host-controlled `/common/clevis-gateway` plugin.
///
/// Two feature branches independently appended fields at the v10 tail:
/// - multi-instance/v-kernel appended `vkernel_id`, `kernel_data_call` and
///   `kernel_service_call`;
/// - plugin-bridge/worker appended `bridge_call` for the host-controlled
///   `/system/plugin-bridge` system plugin, which proxies HostApi operations on
///   behalf of worker-hosted plugins.
///
/// The merged layout keeps both groups in append-only order and bumps the
/// negotiated version to v11 (`ABI_VERSION` stays 6): after the v9 prefix the
/// fields are `vkernel_id`, `kernel_data_call`, `kernel_service_call`,
/// `bridge_call`. The host accepts legacy plugin ranges intersecting
/// `9..=11` and negotiates the effective version; legacy v9 plugins
/// (`api_max = 9`) still negotiate effective 9, while plugins with
/// `api_max < 9` are rejected.
///
/// v10 is NOT a compatible merge point: the two branches occupied the first
/// v10 tail slot with different function pointers (`vkernel_id` vs
/// `bridge_call`), so a descriptor whose newest supported version is exactly
/// v10 (`api_max == 10`) must be rejected fail-closed. `PluginDescriptor` has
/// no layout discriminator and the loader hands every plugin the single merged
/// v11 table; silently loading a stale v10 binary would misinterpret callback
/// slots and jump through the wrong function pointer. Rebuild such plugins with
/// the merged v11 SDK.
pub const HOST_API_VERSION: u32 = 11;
/// Lowest legacy HostApi version accepted by this host (v9 plugins).
pub const HOST_API_MIN_SUPPORTED: u32 = 9;
pub const PLUGIN_ENTRY_SYMBOL: &[u8] = b"clevis_plugin_entry\0";
pub const PLUGIN_DESCRIPTOR_SYMBOL: &[u8] = b"clevis_plugin_descriptor\0";

pub const STATUS_OK: c_int = 0;
pub const STATUS_BUFFER_TOO_SMALL: c_int = 1;
pub const STATUS_ERROR: c_int = 2;
pub const STATUS_PERMISSION_DENIED: c_int = 3;
pub const STATUS_NOT_FOUND: c_int = 4;
pub const STATUS_UNAVAILABLE: c_int = 5;
pub const STATUS_NOT_SUPPORTED: c_int = 6;
pub const STATUS_CANCELLED: c_int = 7;
pub const STATUS_TIMEOUT: c_int = 8;

/// Plugin capability bits advertised in PluginDescriptor::capabilities.
pub const CAP_SYNC: u64 = 1 << 0;
pub const CAP_STREAM: u64 = 1 << 1;
pub const CAP_STATE_MIGRATION: u64 = 1 << 2;
pub const CAP_EVENTS: u64 = 1 << 3;
pub const CAP_SHM: u64 = 1 << 4;
/// Plugin can serve as a `layer kernel-public` kernel service (HostApi v11).
pub const CAP_KERNEL_SERVICE: u64 = 1 << 5;

/// Static plugin descriptor exported by plugins through the SDK macro.
///
/// artifact_hash is zero when the build pipeline did not embed a digest; the
/// host always computes the actual artifact digest and verifies a non-zero
/// value here against it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginDescriptor {
    pub descriptor_size: u32,
    pub abi_version: u32,
    pub interface_hash: u64,
    pub api_min: u32,
    pub api_max: u32,
    pub capabilities: u64,
    pub plugin_id_ptr: *const u8,
    pub plugin_id_len: usize,
    pub version_ptr: *const u8,
    pub version_len: usize,
    pub artifact_hash: [u8; 32],
    pub state_schema_version: u32,
    pub reserved: u32,
}

unsafe impl Sync for PluginDescriptor {}
unsafe impl Send for PluginDescriptor {}

impl PluginDescriptor {
    pub const SIZE: usize = std::mem::size_of::<Self>();
}

pub type PluginEntryFn = unsafe extern "C" fn() -> PluginApi;
pub type PluginDescriptorFn = unsafe extern "C" fn() -> *const PluginDescriptor;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApi {
    pub abi_version: u32,
    pub invoke: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    pub reload: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    pub status: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Reads a durable state value owned by the calling plugin.
    pub state_get: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        key_ptr: *const u8,
        key_len: usize,
        value_ptr: *mut u8,
        value_cap: usize,
        value_len: *mut usize,
    ) -> c_int,
    /// Writes a durable state value owned by the calling plugin.
    pub state_set: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        key_ptr: *const u8,
        key_len: usize,
        value_ptr: *const u8,
        value_len: usize,
    ) -> c_int,
    /// Deletes a durable state value owned by the calling plugin.
    pub state_delete:
        unsafe extern "C" fn(host_ctx: *mut c_void, key_ptr: *const u8, key_len: usize) -> c_int,
    /// Grants a service permission to a plugin. Request is bincode PermissionRequest.
    pub grant: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Revokes a service permission.
    pub revoke: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns the current effective permission table as bincode PermissionStore.
    pub permissions: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns plugin mount overrides as bincode HashMap<String, String>.
    pub plugin_mounts: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Publish an event to a topic path. Permission is checked against topic.
    pub event_publish: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        topic_ptr: *const u8,
        topic_len: usize,
        payload_ptr: *const u8,
        payload_len: usize,
    ) -> c_int,
    /// Subscribe the calling generation to a topic path.
    pub event_subscribe: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        topic_ptr: *const u8,
        topic_len: usize,
        subscription_id: *mut u64,
    ) -> c_int,
    /// Poll the next event for a subscription. Returns STATUS_NOT_FOUND on timeout.
    pub event_poll: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        subscription_id: u64,
        timeout_ms: u64,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    pub event_unsubscribe:
        unsafe extern "C" fn(host_ctx: *mut c_void, subscription_id: u64) -> c_int,
    /// Create a host-owned shared memory region bound to the calling generation.
    pub shm_create:
        unsafe extern "C" fn(host_ctx: *mut c_void, size: usize, region_id: *mut u64) -> c_int,
    /// Map a shared region for zero-copy access inside the host process.
    pub shm_map: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        region_id: u64,
        ptr_out: *mut *mut u8,
        len_out: *mut usize,
    ) -> c_int,
    pub shm_unmap: unsafe extern "C" fn(host_ctx: *mut c_void, region_id: u64) -> c_int,
    /// Starts an asynchronous RPC bound to the current generation.
    pub invoke_async: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        task_id_out: *mut u64,
    ) -> c_int,
    /// Waits for a task and returns its bincode RpcResponse.
    pub task_await: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        task_id: u64,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns task state: 0 pending, 1 running, 2 finished, 3 cancelled, 4 failed.
    pub task_status:
        unsafe extern "C" fn(host_ctx: *mut c_void, task_id: u64, state_out: *mut u32) -> c_int,
    pub task_cancel: unsafe extern "C" fn(host_ctx: *mut c_void, task_id: u64) -> c_int,
    /// Opens a streaming RPC; returns a host stream handle.
    pub invoke_stream: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        stream_id_out: *mut u64,
    ) -> c_int,
    /// Reads the next stream chunk. Returns STATUS_NOT_FOUND when finished.
    pub stream_next: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        stream_id: u64,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    pub stream_cancel: unsafe extern "C" fn(host_ctx: *mut c_void, stream_id: u64) -> c_int,
    /// Returns the identity that invoked the current plugin call. HostApi v7.
    pub caller_id: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns the effective mount path of the identity that invoked the
    /// current plugin call, or STATUS_NOT_FOUND when the caller has no mount
    /// (internal host/CLI identities). HostApi v8.
    pub caller_mount: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Lists active provider interfaces as bincode `Vec<InterfaceCatalogEntry>`.
    /// Only the `/common/clevis-gateway` plugin may call this while serving a
    /// real invocation. HostApi v9.
    pub interfaces_list: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Invokes a routed interface through the host gateway. Request is bincode
    /// `GatewayInvokeRequest`; response is `clevis_rpc::encode_response` encoded
    /// `RpcResponse`. HostApi v9.
    pub gateway_invoke: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Appends a gateway audit event. Request is bincode `GatewayAuditRequest`;
    /// the response payload is empty. HostApi v9.
    pub gateway_audit: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns the current/bound logical v-kernel id as UTF-8, or
    /// `STATUS_NOT_FOUND` in kernel/internal scope with no active v-kernel.
    /// Introduced on the multi-instance branch as HostApi v10; retained at the
    /// v11 tail position after the v9 prefix.
    pub vkernel_id: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Executes a bincode `KernelDataRequest`; response is bincode
    /// `KernelDataResponse`. Identity comes only from host context/scope.
    /// Introduced on the multi-instance branch as HostApi v10.
    pub kernel_data_call: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Calls a selected, pinned kernel-public service method. Introduced on
    /// the multi-instance branch as HostApi v10.
    pub kernel_service_call: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        service_ptr: *const u8,
        service_len: usize,
        method_ptr: *const u8,
        method_len: usize,
        payload_ptr: *const u8,
        payload_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Executes a bridge host operation on behalf of a worker-hosted plugin.
    /// Request and response are bincode `BridgeHostCall` / raw payload owned by
    /// `clevis-bridge-protocol`; only the host-controlled plugin-bridge system
    /// plugin may call this. Introduced on the plugin-bridge branch as
    /// HostApi v10 and merged at the final v11 tail position.
    pub bridge_call: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
}

/// Negotiates the effective HostApi version for a plugin descriptor range.
///
/// The host supports `HOST_API_MIN_SUPPORTED..=HOST_API_VERSION` (currently
/// `9..=11`). A plugin is compatible when `api_min <= HOST_API_VERSION` and
/// `api_max >= HOST_API_MIN_SUPPORTED`; for v11-capable ranges the effective
/// version is `min(api_max, HOST_API_VERSION)`. Legacy v9 plugins (e.g.
/// `1..=9`) negotiate effective 9; the merged SDK advertises `11..=11`.
///
/// Descriptors whose newest supported version is exactly v10 (`api_max == 10`,
/// covering `1..=10`, `9..=10` and `10..=10`) are rejected with `None`. HostApi
/// v10 was an incompatible dual layout on the two feature branches (the first
/// v10 tail slot was `vkernel_id` on multi-instance and `bridge_call` on
/// plugin-bridge), and the descriptor carries no layout field, so the host
/// cannot safely map either v10 binary onto the merged v11 table. Rebuild
/// against the v11 SDK. Ranges that already reach v11 (`api_max >= 11`,
/// including a spanning `10..=11`) negotiate effective 11.
pub fn negotiate_host_api(api_min: u32, api_max: u32) -> Option<u32> {
    if api_min > api_max {
        return None;
    }
    if api_min > HOST_API_VERSION || api_max < HOST_API_MIN_SUPPORTED {
        return None;
    }
    // Fail closed on the mutually incompatible v10-only layouts.
    if api_max == 10 {
        return None;
    }
    let effective = api_max.min(HOST_API_VERSION);
    if effective < api_min || effective < HOST_API_MIN_SUPPORTED {
        return None;
    }
    Some(effective)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginApi {
    pub abi_version: u32,
    pub create: unsafe extern "C" fn(
        host_api: *const HostApi,
        host_ctx: *mut c_void,
        config_ptr: *const u8,
        config_len: usize,
    ) -> *mut c_void,
    pub invoke: unsafe extern "C" fn(
        instance: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    pub health: unsafe extern "C" fn(instance: *mut c_void) -> c_int,
    pub deactivate: unsafe extern "C" fn(instance: *mut c_void),
    pub destroy: unsafe extern "C" fn(instance: *mut c_void),
    /// Opens a response stream. Response payload is bincode Vec<Vec<u8>>.
    pub stream: unsafe extern "C" fn(
        instance: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Migrates durable state between schema versions. Both buffers are bincode
    /// Vec<(Vec<u8>, Vec<u8>)> local key/value snapshots.
    pub migrate_state: unsafe extern "C" fn(
        instance: *mut c_void,
        from_schema: u32,
        to_schema: u32,
        input_ptr: *const u8,
        input_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_api_v11_negotiates_v9_and_v11_but_rejects_dual_layout_v10() {
        assert_eq!(ABI_VERSION, 6);
        assert_eq!(HOST_API_VERSION, 11);
        assert_eq!(HOST_API_MIN_SUPPORTED, 9);
        assert_eq!(CAP_KERNEL_SERVICE, 1 << 5);

        // Legacy v9 plugins (including the old 1..=9 SDK range) keep effective 9.
        assert_eq!(negotiate_host_api(1, 9), Some(9));
        assert_eq!(negotiate_host_api(9, 9), Some(9));
        // v10-only descriptors are fail-closed: the two branches shipped
        // incompatible v10 tail layouts (vkernel_id vs bridge_call) and the
        // descriptor has no layout discriminator, so none may negotiate 10.
        assert_eq!(negotiate_host_api(1, 10), None);
        assert_eq!(negotiate_host_api(9, 10), None);
        assert_eq!(negotiate_host_api(10, 10), None);
        // Merged v11 SDK descriptor and ranges that already reach v11.
        assert_eq!(negotiate_host_api(11, 11), Some(11));
        assert_eq!(negotiate_host_api(9, 11), Some(11));
        assert_eq!(negotiate_host_api(10, 11), Some(11));
        assert_eq!(negotiate_host_api(1, 11), Some(11));
        assert_eq!(negotiate_host_api(11, 12), Some(11));

        assert_eq!(negotiate_host_api(1, 8), None);
        assert_eq!(negotiate_host_api(8, 8), None);
        assert_eq!(negotiate_host_api(12, 12), None);
        assert_eq!(negotiate_host_api(11, 10), None);
        assert_eq!(negotiate_host_api(12, 11), None);
    }

    #[test]
    fn host_api_v11_callbacks_are_appended_after_v9_prefix_in_merged_order() {
        let callback = std::mem::size_of::<unsafe extern "C" fn()>();
        let vkernel_id = std::mem::offset_of!(HostApi, vkernel_id);
        let data_call = std::mem::offset_of!(HostApi, kernel_data_call);
        let service_call = std::mem::offset_of!(HostApi, kernel_service_call);
        let bridge_call = std::mem::offset_of!(HostApi, bridge_call);
        assert!(vkernel_id > std::mem::offset_of!(HostApi, gateway_audit));
        assert_eq!(data_call, vkernel_id + callback);
        assert_eq!(service_call, data_call + callback);
        assert_eq!(bridge_call, service_call + callback);
        // bridge_call is the final field; the struct size ends right after it.
        assert_eq!(std::mem::size_of::<HostApi>(), bridge_call + callback);
    }
}
