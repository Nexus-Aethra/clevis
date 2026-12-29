use std::ffi::c_void;
use std::os::raw::{c_char, c_int};

/// Exact ABI layout version. The host only loads plugins built for this value.
pub const ABI_VERSION: u32 = 6;
/// Highest (and only) HostApi capability version provided by this host.
///
/// The host implements exactly HostApi **v11** on top of `ABI_VERSION` 6. The
/// v11 table is the merged layout of the multi-instance/v-kernel and
/// plugin-bridge/worker branches: after the gateway callbacks the append-only
/// tail order is `vkernel_id`, `kernel_data_call`, `kernel_service_call`,
/// `bridge_call`.
///
/// There is deliberately **no backward-compatibility layer**. Descriptors
/// advertising any pre-v11 range (`api_min < 11`, including the old
/// `1..=9` / `9..=11` / `10..=11` / `10..=10` ranges) are rejected fail-closed
/// by [`negotiate_host_api`] with `AbiMismatch`; every first-party SDK macro,
/// template and fixture advertises the exact `11..=11` range.
pub const HOST_API_VERSION: u32 = 11;
pub const PLUGIN_ENTRY_SYMBOL: &[u8] = b"clevis_plugin_entry\0";
pub const PLUGIN_DESCRIPTOR_SYMBOL: &[u8] = b"clevis_plugin_descriptor\0";
/// Optional generic process-entry symbol exported by plugins that need to
/// re-execute the host binary as their own isolated process (for example a
/// plugin-owned worker/subprocess runtime). The host's domain-neutral
/// `plugin-process` command loads the library and calls this symbol without
/// initializing kernel/UI/profile state.
pub const PLUGIN_PROCESS_ENTRY_SYMBOL: &[u8] = b"clevis_plugin_process_entry\0";
pub type PluginProcessEntryFn =
    unsafe extern "C" fn(argc: c_int, argv: *const *const c_char) -> c_int;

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

// ---------------------------------------------------------------------------
// Direct C ABI v1 (design: docs/design/07_CLEVIS_DIRECT_ABI_AND_MEMORY_SERVICE.md)
// ---------------------------------------------------------------------------

/// Direct in-process C ABI version. This is intentionally separate from the
/// routed `ABI_VERSION`; direct descriptors are only accepted from the same
/// process native backend and never cross an RPC serialization boundary.
pub const DIRECT_ABI_VERSION: u32 = 1;
pub const DIRECT_DESCRIPTOR_SYMBOL: &[u8] = b"clevis_plugin_direct_v1\0";
pub const DIRECT_TRUST_TRUSTED_NATIVE: &str = "trusted-native";
pub const DIRECT_HOST_SERVICES_ABI_VERSION: u32 = 1;

/// Direct thread-safety capability bits advertised by a service/descriptor.
pub const DIRECT_CAP_THREAD_SAFE: u64 = 1 << 0;
pub const DIRECT_CAP_REENTRANT_CALLBACKS: u64 = 1 << 1;

/// Direct call status codes (fixed-width C `int32_t`).
pub const DIRECT_STATUS_OK: i32 = 0;
pub const DIRECT_STATUS_INVALID_ARGUMENT: i32 = 1;
pub const DIRECT_STATUS_NOT_FOUND: i32 = 2;
pub const DIRECT_STATUS_PERMISSION_DENIED: i32 = 3;
pub const DIRECT_STATUS_UNSUPPORTED_VERSION: i32 = 4;
pub const DIRECT_STATUS_STALE_GENERATION: i32 = 5;
pub const DIRECT_STATUS_BUSY: i32 = 6;
pub const DIRECT_STATUS_OUT_OF_MEMORY: i32 = 7;
pub const DIRECT_STATUS_DEVICE_ERROR: i32 = 8;
pub const DIRECT_STATUS_NOT_SUPPORTED: i32 = 9;
pub const DIRECT_STATUS_INTERNAL: i32 = 10;

/// One service described by a direct descriptor. `vtable` points at a
/// plugin-owned, fixed-width C function table whose first two fields are
/// `{ u32 struct_size; u32 abi_version; }` and whose layout is identified by
/// the manifest service path/version.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClevisDirectService {
    pub struct_size: u32,
    pub api_version: u32,
    pub path_ptr: *const u8,
    pub path_len: usize,
    pub vtable: *const c_void,
    pub vtable_size: usize,
    pub capabilities: u64,
}

unsafe impl Send for ClevisDirectService {}
unsafe impl Sync for ClevisDirectService {}

impl ClevisDirectService {
    pub const SIZE: usize = std::mem::size_of::<Self>();
}

/// Direct plugin descriptor returned by `clevis_plugin_direct_v1`.
///
/// All strings are UTF-8 byte slices with explicit pointers + lengths; all
/// pointers are valid for the lifetime of the loaded dynamic library.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClevisDirectDescriptor {
    pub struct_size: u32,
    pub direct_abi_version: u32,
    pub interface_hash: u64,
    pub artifact_hash: [u8; 32],
    pub plugin_id_ptr: *const u8,
    pub plugin_id_len: usize,
    pub version_ptr: *const u8,
    pub version_len: usize,
    pub capabilities: u64,
    pub service_count: u32,
    pub services: *const ClevisDirectService,
    pub host_services_abi_version: u32,
    pub reserved: u32,
}

unsafe impl Send for ClevisDirectDescriptor {}
unsafe impl Sync for ClevisDirectDescriptor {}

impl ClevisDirectDescriptor {
    pub const SIZE: usize = std::mem::size_of::<Self>();
}

pub type DirectLogFn = unsafe extern "C" fn(
    host_ctx: *mut c_void,
    level: u32,
    message_ptr: *const u8,
    message_len: usize,
);
pub type DirectMetricFn =
    unsafe extern "C" fn(host_ctx: *mut c_void, name_ptr: *const u8, name_len: usize, value: u64);
pub type DirectReportErrorFn = unsafe extern "C" fn(
    host_ctx: *mut c_void,
    code: i32,
    message_ptr: *const u8,
    message_len: usize,
);

/// Minimal direct host services injected into a same-process plugin. Callbacks
/// are copied by value by the plugin; `host_ctx` is host-owned and stable for
/// the generation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClevisHostServices {
    pub struct_size: u32,
    pub abi_version: u32,
    pub host_ctx: *mut c_void,
    pub plugin_generation: u64,
    pub plugin_id_ptr: *const u8,
    pub plugin_id_len: usize,
    pub log: Option<DirectLogFn>,
    pub metric: Option<DirectMetricFn>,
    pub report_error: Option<DirectReportErrorFn>,
}

unsafe impl Send for ClevisHostServices {}
unsafe impl Sync for ClevisHostServices {}

impl ClevisHostServices {
    pub const SIZE: usize = std::mem::size_of::<Self>();
}

pub type DirectDescriptorFn = unsafe extern "C" fn() -> *const ClevisDirectDescriptor;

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

/// Negotiates the only supported HostApi version (v11) for a descriptor range.
///
/// Only descriptors whose lower bound is exactly v11 and whose range reaches
/// v11 are accepted: the current SDK emits `11..=11`, and a forward
/// `11..=n` range is also accepted and resolves to 11. Every range with
/// `api_min < 11` — `1..=9`, `9..=11`, `10..=11`, `10..=10`, `9..=10`,
/// `1..=10`, … — is rejected with `None`, so the loader fails closed with
/// `AbiMismatch`. There is no v9/v10 fallback and no effective-version
/// downgrade; rebuild every plugin against the v11 SDK.
pub fn negotiate_host_api(api_min: u32, api_max: u32) -> Option<u32> {
    if api_min > api_max {
        return None;
    }
    // Only the v11 floor is supported. A lower bound below 11 means a legacy
    // descriptor (v9/v10 or a spanning range) and must be rejected outright.
    if api_min != HOST_API_VERSION || api_max < HOST_API_VERSION {
        return None;
    }
    Some(HOST_API_VERSION)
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
    fn host_api_only_v11_is_negotiated_and_all_legacy_ranges_rejected() {
        assert_eq!(ABI_VERSION, 6);
        assert_eq!(HOST_API_VERSION, 11);
        assert_eq!(CAP_KERNEL_SERVICE, 1 << 5);

        // Current SDK descriptor and forward v11 ranges.
        assert_eq!(negotiate_host_api(11, 11), Some(11));
        assert_eq!(negotiate_host_api(11, 12), Some(11));

        // Every pre-v11 / spanning-legacy / inverted / future-only range is
        // rejected: there is no v9/v10 fallback or effective downgrade.
        for (api_min, api_max) in [
            (1, 9),
            (9, 9),
            (1, 10),
            (9, 10),
            (10, 10),
            (1, 11),
            (9, 11),
            (10, 11),
            (1, 8),
            (8, 8),
            (11, 10),
            (12, 12),
            (12, 11),
        ] {
            assert_eq!(
                negotiate_host_api(api_min, api_max),
                None,
                "expected {api_min}..={api_max} to be rejected"
            );
        }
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
    #[test]
    fn direct_abi_layout_is_fixed_width_and_matches_c_header() {
        assert_eq!(DIRECT_ABI_VERSION, 1);
        assert_eq!(std::mem::size_of::<ClevisDirectService>(), 48);
        assert_eq!(std::mem::size_of::<ClevisDirectDescriptor>(), 112);
        assert_eq!(std::mem::size_of::<ClevisHostServices>(), 64);
        assert_eq!(
            std::mem::offset_of!(ClevisDirectDescriptor, direct_abi_version),
            4
        );
        assert_eq!(
            std::mem::offset_of!(ClevisDirectDescriptor, artifact_hash),
            16
        );
        assert_eq!(std::mem::offset_of!(ClevisDirectDescriptor, services), 96);
        assert_eq!(std::mem::offset_of!(ClevisDirectService, vtable), 24);
        assert_eq!(
            std::mem::offset_of!(ClevisHostServices, plugin_generation),
            16
        );
        assert_eq!(std::mem::offset_of!(ClevisHostServices, log), 40);
    }
}
