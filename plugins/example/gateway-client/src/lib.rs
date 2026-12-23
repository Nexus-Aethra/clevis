#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::provides::demo_gateway_client;
use rpc::types::*;
use std::time::Duration;

struct GatewayClient {
    _host: HostContext,
}

impl Plugin for GatewayClient {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { _host: host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (demo_gateway_client::PATH, demo_gateway_client::ECHO) => Ok(request.payload.clone()),
            (demo_gateway_client::PATH, demo_gateway_client::TYPED_ECHO) => {
                let input: EchoRequest = decode_typed(&request.payload)?;
                encode_typed(&EchoResponse {
                    name: input.name,
                    count: input.count,
                    tags: input.tags,
                    note: input.note,
                })
            }
            (demo_gateway_client::PATH, demo_gateway_client::SLOW) => {
                std::thread::sleep(Duration::from_millis(400));
                Ok(b"slow-done".to_vec())
            }
            (demo_gateway_client::PATH, demo_gateway_client::CANCELLED) => {
                Err(RpcError::new("CANCELLED", "echo target cancelled"))
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown gateway-client method")),
        }
    }
}

export_plugin!(GatewayClient, "gateway-client", "0.1.0");
