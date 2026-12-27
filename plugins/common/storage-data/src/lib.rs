#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_plugin_sdk::clevis_kernel_api::{
    namespace_for_path, DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use rpc::provides::system_storage_data;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Deserialize)]
struct PutRequest {
    path: String,
    key: String,
    payload: Vec<u8>,
}

#[derive(Debug, Deserialize)]
struct GetRequest {
    path: String,
    key: String,
}

#[derive(Debug, Deserialize)]
struct DeleteRequest {
    path: String,
    key: String,
}

#[derive(Debug, Deserialize)]
struct ListRequest {
    path: String,
    prefix: String,
}

#[derive(Debug, Serialize)]
struct GetResponse {
    found: bool,
    payload: Vec<u8>,
}

#[derive(Debug, Serialize)]
struct ListResponse {
    keys: Vec<String>,
}

struct StorageDataPlugin {
    host: HostContext,
    next_request_id: u64,
}

impl StorageDataPlugin {
    fn data_call(&mut self, op: KernelDataOp) -> Result<KernelDataResponse, RpcError> {
        self.next_request_id += 1;
        let request = KernelDataRequest::new(self.next_request_id, op);
        self.host.kernel_data_call(&request)
    }

    fn map_data_error(error: clevis_plugin_sdk::clevis_kernel_api::DataError) -> RpcError {
        match error.code {
            DataErrorCode::AccessDenied => RpcError::new(
                "PERMISSION_DENIED",
                "caller cannot access storage path outside its mount",
            ),
            _ => RpcError::new(error.code.as_str(), error.message),
        }
    }

    fn decode<T: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<T, RpcError> {
        bincode::deserialize(payload).map_err(|error| {
            RpcError::new("BAD_REQUEST", format!("invalid storage request: {error}"))
        })
    }

    fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, RpcError> {
        bincode::serialize(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
    }
}

impl Plugin for StorageDataPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 =
        clevis_plugin_sdk::clevis_abi::CAP_SYNC | clevis_plugin_sdk::clevis_abi::CAP_KERNEL_SERVICE;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self {
            host,
            next_request_id: 1,
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service != system_storage_data::PATH {
            return Err(RpcError::new("NOT_FOUND", "unknown storage-data service"));
        }
        match request.method.as_str() {
            system_storage_data::PUT => {
                let input: PutRequest = Self::decode(&request.payload)?;
                if input.path.is_empty() {
                    return Err(RpcError::new("BAD_REQUEST", "storage path is required"));
                }
                let response = self.data_call(KernelDataOp::PathPut {
                    path: input.path,
                    key: input.key,
                    payload: input.payload,
                })?;
                if !response.ok {
                    return Err(Self::map_data_error(response.error.unwrap_or_else(|| {
                        clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                            DataErrorCode::Engine,
                            "storage path write failed",
                        )
                    })));
                }
                Self::encode(&true)
            }
            system_storage_data::GET => {
                let input: GetRequest = Self::decode(&request.payload)?;
                let response = self.data_call(KernelDataOp::PathGet {
                    path: input.path,
                    key: input.key,
                })?;
                if response.ok {
                    return Self::encode(&GetResponse {
                        found: true,
                        payload: response.payload.unwrap_or_default(),
                    });
                }
                let error = response.error.unwrap_or_else(|| {
                    clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                        DataErrorCode::Engine,
                        "storage path read failed",
                    )
                });
                if error.code == DataErrorCode::NotFound {
                    return Self::encode(&GetResponse {
                        found: false,
                        payload: Vec::new(),
                    });
                }
                Err(Self::map_data_error(error))
            }
            system_storage_data::DELETE => {
                let input: DeleteRequest = Self::decode(&request.payload)?;
                let response = self.data_call(KernelDataOp::PathDelete {
                    path: input.path,
                    key: input.key,
                })?;
                if !response.ok {
                    return Err(Self::map_data_error(response.error.unwrap_or_else(|| {
                        clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                            DataErrorCode::Engine,
                            "storage path delete failed",
                        )
                    })));
                }
                let deleted = response
                    .payload
                    .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
                    .unwrap_or(false);
                Self::encode(&deleted)
            }
            system_storage_data::LIST => {
                let input: ListRequest = Self::decode(&request.payload)?;
                let response = self.data_call(KernelDataOp::PathList {
                    path: input.path,
                    prefix: input.prefix,
                })?;
                if !response.ok {
                    return Err(Self::map_data_error(response.error.unwrap_or_else(|| {
                        clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                            DataErrorCode::Engine,
                            "storage path list failed",
                        )
                    })));
                }
                let keys: Vec<String> = response
                    .payload
                    .and_then(|bytes| bincode::deserialize(&bytes).ok())
                    .unwrap_or_default();
                Self::encode(&ListResponse { keys })
            }
            system_storage_data::PING => {
                let vkernel = self.host.vkernel_id()?.unwrap_or_else(|| "none".into());
                serde_json::to_vec(&json!({
                    "ok": true,
                    "service": "storage-data",
                    "vkernel": vkernel,
                    "api_version": 1,
                    "engine": "kernel-path-mapper",
                }))
                .map_err(|error| RpcError::new("ENCODE", error.to_string()))
            }
            system_storage_data::RESOLVE_NAMESPACE => {
                let path = std::str::from_utf8(&request.payload)
                    .map_err(|_| RpcError::new("BAD_REQUEST", "path is not UTF-8"))?;
                let normalized = clevis_manifest::normalize_path(path)
                    .ok_or_else(|| RpcError::new("BAD_REQUEST", "invalid storage path"))?;
                Ok(namespace_for_path(&normalized).into_bytes())
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown storage-data method {other}"),
            )),
        }
    }
}

export_plugin!(StorageDataPlugin, "storage-data", "0.1.0");
