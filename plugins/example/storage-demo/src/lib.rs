#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::imports::common_storage::Client as StorageClient;
use rpc::provides::{common_close_storage_demo, common_initial_storage_demo, demo_storage_demo};
use rpc::types::*;

/// Demo plugin mount path; the shared storage plugin maps this path to its own
/// durable namespace, so the demo never refers to DB tables or namespaces.
const STORAGE_PATH: &str = "/demo/storage-demo";

struct StorageDemo {
    host: HostContext,
    /// In-memory state that would be lost on reload unless close persists it
    /// and the next generation's standard initial hook restores it.
    remembered: String,
}

impl Plugin for StorageDemo {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self {
            host,
            remembered: String::new(),
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (demo_storage_demo::PATH, demo_storage_demo::STORE) => {
                let input: DemoStoreRequest = decode_typed(&request.payload)?;
                let ok = StorageClient::new(&self.host).put(&StoragePutRequest {
                    path: STORAGE_PATH.into(),
                    key: input.key.clone(),
                    payload: input.value.as_bytes().to_vec(),
                })?;
                if !ok {
                    return Err(RpcError::new("STORE", "storage put returned false"));
                }
                encode_typed(&DemoStoreResponse {
                    key: input.key,
                    value: input.value,
                })
            }
            (demo_storage_demo::PATH, demo_storage_demo::LOAD) => {
                let input: DemoLoadRequest = decode_typed(&request.payload)?;
                let response = StorageClient::new(&self.host).get(&StorageGetRequest {
                    path: STORAGE_PATH.into(),
                    key: input.key,
                })?;
                encode_typed(&DemoLoadResponse {
                    found: response.found,
                    value: String::from_utf8_lossy(&response.payload).into_owned(),
                })
            }
            (demo_storage_demo::PATH, demo_storage_demo::REMOVE) => {
                let input: DemoDeleteRequest = decode_typed(&request.payload)?;
                let deleted = StorageClient::new(&self.host).delete(&StorageDeleteRequest {
                    path: STORAGE_PATH.into(),
                    key: input.key,
                })?;
                encode_typed(&deleted)
            }
            (demo_storage_demo::PATH, demo_storage_demo::KEYS) => {
                let input: DemoListRequest = decode_typed(&request.payload)?;
                let response = StorageClient::new(&self.host).list(&StorageListRequest {
                    path: STORAGE_PATH.into(),
                    prefix: input.prefix,
                })?;
                encode_typed(&DemoListResponse {
                    keys: response.keys,
                })
            }
            (demo_storage_demo::PATH, demo_storage_demo::REMEMBER) => {
                self.remembered = String::from_utf8_lossy(&request.payload).into_owned();
                Ok(self.remembered.as_bytes().to_vec())
            }
            (demo_storage_demo::PATH, demo_storage_demo::RECALL) => {
                Ok(self.remembered.as_bytes().to_vec())
            }
            (common_initial_storage_demo::PATH, common_initial_storage_demo::INITIAL) => {
                // Restore the in-memory field persisted by close. A fresh host
                // may load before the storage grant is applied; treat that as
                // an empty checkpoint instead of blocking plugin startup.
                match StorageClient::new(&self.host).get(&StorageGetRequest {
                    path: STORAGE_PATH.into(),
                    key: "memory".into(),
                }) {
                    Ok(response) if response.found => {
                        self.remembered = String::from_utf8_lossy(&response.payload).into_owned();
                        Ok(b"restored".to_vec())
                    }
                    Ok(_) => Ok(b"initialized".to_vec()),
                    Err(error) if error.code == "PERMISSION_DENIED" => {
                        Ok(b"initial skipped without storage grant".to_vec())
                    }
                    Err(error) => Err(error),
                }
            }
            (common_initial_storage_demo::PATH, common_initial_storage_demo::BOOTSTRAP) => {
                let payload = String::from_utf8_lossy(&request.payload).into_owned();
                let ok = StorageClient::new(&self.host).put(&StoragePutRequest {
                    path: STORAGE_PATH.into(),
                    key: "initialized".into(),
                    payload: payload.as_bytes().to_vec(),
                })?;
                if !ok {
                    return Err(RpcError::new("INIT", "storage put returned false"));
                }
                Ok(format!("initialized:{payload}").into_bytes())
            }
            (common_close_storage_demo::PATH, common_close_storage_demo::CLOSE) => {
                let payload = String::from_utf8_lossy(&request.payload).into_owned();
                let ok = StorageClient::new(&self.host).put(&StoragePutRequest {
                    path: STORAGE_PATH.into(),
                    key: "closed".into(),
                    payload: payload.as_bytes().to_vec(),
                })?;
                if !ok {
                    return Err(RpcError::new("CLOSE", "storage put returned false"));
                }
                if !self.remembered.is_empty() {
                    let saved = StorageClient::new(&self.host).put(&StoragePutRequest {
                        path: STORAGE_PATH.into(),
                        key: "memory".into(),
                        payload: self.remembered.as_bytes().to_vec(),
                    })?;
                    if !saved {
                        return Err(RpcError::new("CLOSE", "storage put memory returned false"));
                    }
                }
                Ok(b"closed".to_vec())
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown storage-demo method")),
        }
    }
}

export_plugin!(StorageDemo, "storage-demo", "0.1.0");
