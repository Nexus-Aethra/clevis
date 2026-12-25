#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};

struct UpgradeFixture {
    _host: HostContext,
}

impl Plugin for UpgradeFixture {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { _host: host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (rpc::provides::demo_a::PATH, rpc::provides::demo_a::PING) => Ok(b"pong A v2".to_vec()),
            _ => Err(RpcError::new("NOT_FOUND", "unknown fixture method")),
        }
    }
}

export_plugin!(UpgradeFixture, "plugin-a", "0.2.0");
