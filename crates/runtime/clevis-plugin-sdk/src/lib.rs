//! Clevis plugin SDK for ABI v6 / HostApi v11.
//!
//! Plugins run inside a kernel/v-kernel host process (design v2.1). A
//! `v-kernel` plugin instance is logically isolated per v-kernel while code
//! is shared through the host `LibraryCache`. Plugins never receive physical
//! data directories, store paths, physical table names or raw SQL handles:
//! logical data access goes through [`HostContext::kernel_data_call`] and
//! [`HostContext::kernel_service_call`], and the current logical v-kernel
//! identity is observable via [`HostContext::vkernel_id`]. The host-controlled
//! `plugin-bridge` system plugin additionally uses
//! [`HostContext::bridge_call`] to proxy HostApi operations for worker-hosted
//! plugins.
//!
//! Every plugin is built against the single supported standard,
//! `api_min = api_max = 11` (see [`SDK_API_MIN`]); the host rejects legacy
//! v9/v10 descriptors with `AbiMismatch` and provides no compatibility
//! fallback. Kernel-public plugins additionally require `CAP_KERNEL_SERVICE`.

pub use clevis_abi;
pub use clevis_kernel_api;
pub use clevis_rpc;

use clevis_abi::{
    HostApi, STATUS_BUFFER_TOO_SMALL, STATUS_CANCELLED, STATUS_NOT_FOUND, STATUS_NOT_SUPPORTED,
    STATUS_OK, STATUS_PERMISSION_DENIED, STATUS_TIMEOUT, STATUS_UNAVAILABLE,
};
use clevis_rpc::{
    decode_response, encode_request, PermissionRequest, PermissionStore, ReloadReport,
    ReloadRequest, RpcError, RpcRequest, RpcResponse, RuntimeStatus, StreamHandle, TaskHandle,
    RPC_VERSION,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

/// Internal helper used by the export macro to avoid requiring plugin crates
/// to depend on bincode directly.
#[doc(hidden)]
pub fn __clevis_encode_bincode<T: clevis_rpc::serde::Serialize>(value: &T) -> Vec<u8> {
    bincode::serialize(value).unwrap_or_default()
}

/// Minimum (and only) HostApi version emitted by the current SDK descriptor
/// macro. The descriptor advertises the exact `11..=11` range; the host
/// implements only HostApi v11 and rejects every legacy v9/v10 range
/// fail-closed (see `clevis_abi::negotiate_host_api`).
pub const SDK_API_MIN: u32 = 11;

pub trait Plugin {
    const INTERFACE_HASH: u64 = 0;
    const STATE_SCHEMA: u32 = 1;
    /// Capability bits advertised in the descriptor. `layer kernel-public`
    /// plugins must also include `clevis_abi::CAP_KERNEL_SERVICE`.
    const CAPABILITIES: u64 = clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError>
    where
        Self: Sized;
    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError>;

    fn health(&mut self) -> Result<(), RpcError> {
        Ok(())
    }

    fn deactivate(&mut self) {}

    fn stream(&mut self, _request: RpcRequest) -> Result<Vec<Vec<u8>>, RpcError> {
        Err(RpcError::new(
            "NOT_SUPPORTED",
            "plugin does not implement streaming RPC",
        ))
    }

    fn migrate_state(
        &mut self,
        _from_schema: u32,
        _to_schema: u32,
        _snapshot: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        Err(RpcError::new(
            "NOT_SUPPORTED",
            "plugin does not implement state migration",
        ))
    }
}

pub struct HostContext {
    host_api: HostApi,
    host_ctx: *mut c_void,
    next_id: AtomicU64,
}

mod caller;
mod context;
mod events;
mod gateway;
mod invoke;
mod kernel;
mod macros;
mod permissions;
mod reload;
mod shm;
mod state;

pub use shm::SharedMapping;
