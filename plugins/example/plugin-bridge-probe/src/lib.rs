#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_abi::{CAP_EVENTS, CAP_STATE_MIGRATION, CAP_STREAM, CAP_SYNC};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};

struct BridgeProbe {
    host: HostContext,
}

impl Plugin for BridgeProbe {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = if cfg!(feature = "state_v2") {
        2
    } else {
        rpc::STATE_SCHEMA
    };
    const CAPABILITIES: u64 = CAP_SYNC | CAP_STREAM | CAP_EVENTS | CAP_STATE_MIGRATION;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        use rpc::provides::demo_probe::*;
        if request.service != PATH {
            return Err(RpcError::new("NOT_FOUND", "unknown probe service"));
        }
        match request.method.as_str() {
            PING => Ok(if request.payload.is_empty() {
                b"pong probe".to_vec()
            } else {
                let mut reply = b"pong probe: ".to_vec();
                reply.extend_from_slice(&request.payload);
                reply
            }),
            STATE_SET => {
                let text = String::from_utf8_lossy(&request.payload);
                let (key, value) = text
                    .split_once('=')
                    .ok_or_else(|| RpcError::new("BAD_REQUEST", "expected key=value"))?;
                self.host.state_set(key, value.as_bytes())?;
                Ok(b"ok".to_vec())
            }
            STATE_GET => {
                let key = String::from_utf8_lossy(&request.payload);
                self.host
                    .state_get(&key)?
                    .ok_or_else(|| RpcError::new("NOT_FOUND", format!("state key {key} not found")))
            }
            HOST_CALL => {
                let reply = self.host.invoke("/demo/b", "ping", request.payload)?;
                let mut out = b"probe->B:".to_vec();
                out.extend_from_slice(&reply);
                Ok(out)
            }
            ASYNC_CALL => {
                let task = self.host.invoke_async("/demo/b", "ping", request.payload)?;
                let reply = self.host.await_task(task)?;
                let mut out = b"probe-async->B:".to_vec();
                out.extend_from_slice(&reply);
                Ok(out)
            }
            STREAM_VIA_HOST => {
                let stream = self
                    .host
                    .invoke_stream("/demo/a", "chunks", request.payload)?;
                let mut out = Vec::new();
                while let Some(chunk) = self.host.stream_next(stream)? {
                    if !out.is_empty() {
                        out.push(b'|');
                    }
                    out.extend_from_slice(&chunk);
                }
                Ok(out)
            }
            EVENT_ROUNDTRIP => {
                let topic = "/demo/probe/events";
                let subscription = self.host.event_subscribe(topic)?;
                self.host.event_publish(topic, &request.payload)?;
                let event = self.host.event_poll(subscription, 2_000).unwrap_or(None);
                let _ = self.host.event_unsubscribe(subscription);
                event.ok_or_else(|| RpcError::new("TIMEOUT", "event was not delivered"))
            }
            SLOW => {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let mut out = b"slow:".to_vec();
                out.extend_from_slice(&request.payload);
                Ok(out)
            }
            LARGE => Ok(vec![b'x'; 8192]),
            HOST_LARGE => {
                let reply = self.host.invoke("/demo/b", "large", request.payload)?;
                let prefix = String::from_utf8_lossy(&reply)
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .to_string();
                Ok(format!("{prefix};len={}", reply.len()).into_bytes())
            }
            CRASH => {
                std::process::abort();
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown probe method")),
        }
    }

    fn health(&mut self) -> Result<(), RpcError> {
        // Exercises a HostApi call while the candidate generation is still
        // pending, before load_plugin installs its routes.
        self.host.state_set("probe:health", b"ok")?;
        Ok(())
    }

    fn migrate_state(
        &mut self,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        if from_schema == 1 && to_schema == 2 {
            let entries: Vec<(Vec<u8>, Vec<u8>)> = decode_typed(snapshot)?;
            self.host.state_set("probe:migrated", b"yes")?;
            return encode_typed(&entries);
        }
        Err(RpcError::new(
            "NOT_SUPPORTED",
            format!("unsupported state migration {from_schema} -> {to_schema}"),
        ))
    }
}

export_plugin!(BridgeProbe, "plugin-bridge-probe", "0.1.0");
