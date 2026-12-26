use std::ffi::c_void;
use std::os::raw::c_int;

/// Exact ABI layout version. The host only loads plugins built for this value.
pub const ABI_VERSION: u32 = 6;
/// Host API capability version negotiated through PluginDescriptor::api_min/api_max.
///
/// v9 appends `interfaces_list`, `gateway_invoke` and `gateway_audit` at the end
/// of `HostApi` for the host-controlled `/common/clevis-gateway` plugin.
/// v10 appends `bridge_call` for the host-controlled `/system/plugin-bridge`
/// system plugin, which proxies HostApi operations on behalf of worker-hosted
/// plugins. Because the layout grows, plugins must be rebuilt with an
/// `api_max` of at least 10; older plugins are rejected by the loader as
/// incompatible.
pub const HOST_API_VERSION: u32 = 10;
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
    /// Executes a bridge host operation on behalf of a worker-hosted plugin.
    /// Request and response are bincode `BridgeHostCall` / raw payload owned by
    /// `clevis-bridge-protocol`; only the host-controlled plugin-bridge system
    /// plugin may call this. HostApi v10.
    pub bridge_call: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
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
