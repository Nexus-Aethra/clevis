use std::ffi::c_void;
use std::os::raw::c_int;

pub const ABI_VERSION: u32 = 5;
pub const PLUGIN_ENTRY_SYMBOL: &[u8] = b"clevis_plugin_entry\0";

pub const STATUS_OK: c_int = 0;
pub const STATUS_BUFFER_TOO_SMALL: c_int = 1;
pub const STATUS_ERROR: c_int = 2;
pub const STATUS_PERMISSION_DENIED: c_int = 3;
pub const STATUS_NOT_FOUND: c_int = 4;
pub const STATUS_UNAVAILABLE: c_int = 5;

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
    /// Returns STATUS_NOT_FOUND when the key does not exist, and
    /// STATUS_BUFFER_TOO_SMALL with the required length when the buffer is short.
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
    /// Returns STATUS_NOT_FOUND when the key does not exist.
    pub state_delete:
        unsafe extern "C" fn(host_ctx: *mut c_void, key_ptr: *const u8, key_len: usize) -> c_int,
    /// Grants a service permission to a plugin. Request is bincode
    /// `PermissionRequest`.
    pub grant: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Revokes a service permission. Request is bincode `PermissionRequest`;
    /// response is bincode bool (whether a grant was removed).
    pub revoke: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        request_ptr: *const u8,
        request_len: usize,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns the current effective permission table as bincode `PermissionStore`.
    pub permissions: unsafe extern "C" fn(
        host_ctx: *mut c_void,
        response_ptr: *mut u8,
        response_cap: usize,
        response_len: *mut usize,
    ) -> c_int,
    /// Returns plugin mount overrides as bincode `HashMap<String, String>`.
    pub plugin_mounts: unsafe extern "C" fn(
        host_ctx: *mut c_void,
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
}

pub type PluginEntryFn = unsafe extern "C" fn() -> PluginApi;
