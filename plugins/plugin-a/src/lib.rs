#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::imports::demo_b::Client as BClient;
use rpc::provides::demo_a;
use rpc::types::{RememberRequest, RememberResponse};

struct PluginA {
    host: HostContext,
}

impl Plugin for PluginA {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = if cfg!(feature = "state_v2") {
        2
    } else {
        rpc::STATE_SCHEMA
    };
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC
        | clevis_plugin_sdk::clevis_abi::CAP_STREAM
        | clevis_plugin_sdk::clevis_abi::CAP_STATE_MIGRATION
        | clevis_plugin_sdk::clevis_abi::CAP_EVENTS
        | clevis_plugin_sdk::clevis_abi::CAP_SHM;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == demo_a::PATH && request.method == demo_a::PING {
            return Ok(if cfg!(feature = "v2") {
                b"pong A v2".to_vec()
            } else {
                b"pong A".to_vec()
            });
        }
        if request.service == demo_a::PATH && request.method == demo_a::CALL_B {
            let reply = BClient::new(&self.host).ping(b"hello from A".to_vec())?;
            return Ok(format!("A -> B: {}", String::from_utf8_lossy(&reply)).into_bytes());
        }
        if request.service == demo_a::PATH && request.method == demo_a::SLOW_PING {
            std::thread::sleep(std::time::Duration::from_millis(600));
            return Ok(b"pong A slow".to_vec());
        }
        if request.service == demo_a::PATH && request.method == demo_a::REMEMBER {
            let input: RememberRequest = decode_typed(&request.payload)?;
            self.host
                .state_set(&format!("kv:{}", input.key), input.value.as_bytes())?;
            return encode_typed(&RememberResponse {
                key: input.key,
                value: input.value,
            });
        }
        if request.service == demo_a::PATH && request.method == demo_a::RECALL {
            let input: RememberRequest = decode_typed(&request.payload)?;
            let value = self
                .host
                .state_get(&format!("kv:{}", input.key))?
                .ok_or_else(|| {
                    RpcError::new("NOT_FOUND", format!("state key not found: {}", input.key))
                })?;
            return encode_typed(&RememberResponse {
                key: input.key,
                value: String::from_utf8_lossy(&value).into_owned(),
            });
        }
        Err(RpcError::new("NOT_FOUND", "unknown plugin A method"))
    }

    fn stream(&mut self, request: RpcRequest) -> Result<Vec<Vec<u8>>, RpcError> {
        if request.service == demo_a::PATH && request.method == demo_a::CHUNKS {
            let tag = String::from_utf8_lossy(&request.payload);
            return Ok(vec![
                format!("chunk-1:{tag}").into_bytes(),
                b"chunk-2".to_vec(),
                b"chunk-3".to_vec(),
            ]);
        }
        Err(RpcError::new("NOT_FOUND", "unknown plugin A stream method"))
    }

    fn migrate_state(
        &mut self,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        if from_schema == 1 && to_schema == 2 {
            let entries: Vec<(Vec<u8>, Vec<u8>)> = decode_typed(snapshot)?;
            return encode_typed(&entries);
        }
        Err(RpcError::new(
            "NOT_SUPPORTED",
            format!("unsupported state migration {from_schema} -> {to_schema}"),
        ))
    }
}

export_plugin!(PluginA, "plugin-a", "0.1.0");
