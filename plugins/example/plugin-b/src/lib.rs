#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use rpc::imports::demo_a::Client as AClient;
use rpc::provides::demo_b;
use std::sync::atomic::{AtomicUsize, Ordering};

static LARGE_CALLS: AtomicUsize = AtomicUsize::new(0);

struct PluginB {
    host: HostContext,
}

impl Plugin for PluginB {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == demo_b::PATH && request.method == demo_b::PING {
            return Ok(b"pong B".to_vec());
        }
        if request.service == demo_b::PATH && request.method == demo_b::CALL_A {
            let reply = AClient::new(&self.host).ping(b"hello from B".to_vec())?;
            return Ok(format!("B -> A: {}", String::from_utf8_lossy(&reply)).into_bytes());
        }
        if request.service == demo_b::PATH && request.method == demo_b::LARGE {
            let call = LARGE_CALLS.fetch_add(1, Ordering::SeqCst) + 1;
            let mut payload = format!("counter:{call};").into_bytes();
            payload.extend(std::iter::repeat_n(b'L', 900 * 1024));
            return Ok(payload);
        }
        Err(RpcError::new("NOT_FOUND", "unknown plugin B method"))
    }
}

export_plugin!(PluginB, "plugin-b", "0.1.0");
