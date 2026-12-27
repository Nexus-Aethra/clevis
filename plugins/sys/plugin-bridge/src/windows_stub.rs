//! Windows compatibility stub for the plugin-bridge system plugin.
//!
//! The group-worker transport relies on Unix domain sockets, `SO_PEERCRED`
//! and Unix process/signal semantics. It is intentionally not implemented on
//! Windows in this pass; the ABI surface is still exported by the crate root so
//! the shared loader and descriptor inspection keep working, and every method
//! returns a structured `UNSUPPORTED` error instead of panicking.

use clevis_plugin_sdk::{HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};

pub struct PluginBridge;

impl Plugin for PluginBridge {
    fn new(_host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self)
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        Err(RpcError::new(
            "UNSUPPORTED",
            format!(
                "plugin-bridge worker-group transport is only supported on Unix-like systems ({} {})",
                request.service, request.method
            ),
        ))
    }
}
