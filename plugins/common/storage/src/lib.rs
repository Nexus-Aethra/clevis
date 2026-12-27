#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_manifest::{is_path_within, normalize_path};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::imports::system_nexusdb_record::Client as RecordClient;
use rpc::provides::common_storage;
use rpc::types::*;

const TRUSTED_CALLERS: &[&str] = &["host", "cli", "cli-control"];

struct StoragePlugin {
    host: HostContext,
}

impl Plugin for StoragePlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        Ok(Self { host })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == common_storage::PATH {
            // P4: delegate to the kernel-public storage-data service. The
            // kernel data broker validates the caller mount and maps
            // (v-kernel, path) to the caller's own physical store table.
            match self
                .host
                .kernel_service_call("storage-data", &request.method, &request.payload)
            {
                Ok(bytes) => return Ok(bytes),
                Err(error) if error.code == "NOT_SUPPORTED" => {
                    // Legacy HostSystem mode (kernel data plane not attached):
                    // fall through to the old record-backed implementation.
                }
                Err(error) => return Err(error),
            }
        }
        match (request.service.as_str(), request.method.as_str()) {
            (common_storage::PATH, common_storage::PUT) => {
                let request: StoragePutRequest = decode_typed(&request.payload)?;
                let namespace = self.resolve_namespace(&request.path)?;
                let ok = RecordClient::new(&self.host).put(&DbRecordPutRequest {
                    namespace,
                    key: request.key,
                    schema_version: 1,
                    payload: request.payload,
                })?;
                encode_typed(&ok)
            }
            (common_storage::PATH, common_storage::GET) => {
                let request: StorageGetRequest = decode_typed(&request.payload)?;
                let namespace = self.resolve_namespace(&request.path)?;
                let response = RecordClient::new(&self.host).get(&DbRecordGetRequest {
                    namespace,
                    key: request.key,
                })?;
                encode_typed(&StorageGetResponse {
                    found: response.found,
                    payload: response.payload,
                })
            }
            (common_storage::PATH, common_storage::DELETE) => {
                let request: StorageDeleteRequest = decode_typed(&request.payload)?;
                let namespace = self.resolve_namespace(&request.path)?;
                let deleted = RecordClient::new(&self.host).delete(&DbRecordDeleteRequest {
                    namespace,
                    key: request.key,
                })?;
                encode_typed(&deleted)
            }
            (common_storage::PATH, common_storage::LIST) => {
                let request: StorageListRequest = decode_typed(&request.payload)?;
                let namespace = self.resolve_namespace(&request.path)?;
                let response = RecordClient::new(&self.host).list(&DbRecordListRequest {
                    namespace,
                    prefix: request.prefix,
                })?;
                encode_typed(&StorageListResponse {
                    keys: response.keys,
                })
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown storage method")),
        }
    }
}

impl StoragePlugin {
    /// Maps the caller-visible path to a durable DB namespace. Mounted plugin
    /// callers may only address their own mount or descendants; trusted host
    /// identities may address any normalized path. The namespace encoding is
    /// collision-free and only uses characters accepted by NexusDB namespaces.
    fn resolve_namespace(&self, path: &str) -> Result<String, RpcError> {
        let normalized = normalize_path(path)
            .ok_or_else(|| RpcError::new("BAD_REQUEST", format!("invalid storage path: {path}")))?;
        let caller = self.host.caller_id()?;
        if !TRUSTED_CALLERS.contains(&caller.as_str()) {
            let mount = self.host.caller_mount()?.ok_or_else(|| {
                RpcError::new(
                    "PERMISSION_DENIED",
                    format!("caller {caller} has no mounted path"),
                )
            })?;
            let mount = normalize_path(&mount).ok_or_else(|| {
                RpcError::new("BAD_REQUEST", format!("invalid caller mount: {mount}"))
            })?;
            if !is_path_within(&mount, &normalized) {
                return Err(RpcError::new(
                    "PERMISSION_DENIED",
                    format!("caller {caller} ({mount}) cannot access storage path {normalized}"),
                ));
            }
        }
        Ok(namespace_for_path(&normalized))
    }
}

fn namespace_for_path(path: &str) -> String {
    let mut out = String::with_capacity(5 + path.len() * 2);
    out.push_str("path_");
    for byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-') {
            out.push(*byte as char);
        } else {
            out.push('_');
            out.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
            out.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap_or('0'));
        }
    }
    out
}

export_plugin!(StoragePlugin, "storage", "0.1.0");

#[cfg(test)]
mod tests {
    use super::namespace_for_path;

    #[test]
    fn namespace_encoding_is_stable_and_collision_free() {
        assert_eq!(
            namespace_for_path("/demo/storage-demo"),
            "path__2fdemo_2fstorage-demo"
        );
        assert_eq!(
            namespace_for_path("/demo/storage_2fdemo"),
            "path__2fdemo_2fstorage_5f2fdemo"
        );
        assert_ne!(
            namespace_for_path("/demo/a_b"),
            namespace_for_path("/demo/a_5fb")
        );
    }
}
