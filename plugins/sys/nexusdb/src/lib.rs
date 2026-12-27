#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

mod store;

use clevis_plugin_sdk::clevis_kernel_api::{
    DataErrorCode, KernelDataOp, KernelDataRequest, KernelDataResponse,
};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::provides::{
    system_nexusdb_admin, system_nexusdb_control, system_nexusdb_host, system_nexusdb_kv,
    system_nexusdb_record, system_nexusdb_service,
};
use rpc::types::*;
use serde::Deserialize;
use serde_json::{json, Value};
use store::{Store, StoreError};

#[derive(Debug, Default, Deserialize)]
struct Config {
    data_dir: Option<String>,
    shards: Option<usize>,
}

struct NexusDbPlugin {
    host: HostContext,
    /// Legacy HostSystem mode (P3/legacy host compatibility): the old host
    /// passes an explicit data_dir config. In kernel-public mode config is
    /// empty and all data operations go through the kernel data broker.
    store: Option<Store>,
    next_request_id: u64,
}

impl NexusDbPlugin {
    fn legacy_store(&self) -> Result<&Store, RpcError> {
        self.store.as_ref().ok_or_else(|| {
            RpcError::new(
                "NOT_SUPPORTED",
                "nexusdb legacy plugin storage is not active in kernel-public mode",
            )
        })
    }

    fn data_call(&mut self, op: KernelDataOp) -> Result<KernelDataResponse, RpcError> {
        self.next_request_id += 1;
        let request = KernelDataRequest::new(self.next_request_id, op);
        self.host.kernel_data_call(&request)
    }

    fn data_payload(&mut self, op: KernelDataOp) -> Result<Option<Vec<u8>>, RpcError> {
        match self.data_call(op)? {
            response if response.ok => Ok(response.payload),
            response => {
                let error = response.error.unwrap_or_else(|| {
                    clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                        DataErrorCode::Engine,
                        "kernel data operation failed",
                    )
                });
                Err(RpcError::new(error.code.as_str(), error.message))
            }
        }
    }

    fn context_json(&self, method: &str) -> Result<Vec<u8>, RpcError> {
        let vkernel = self.host.vkernel_id()?.unwrap_or_else(|| "none".into());
        serde_json::to_vec(&json!({
            "ok": true,
            "service": "nexusdb",
            "method": method,
            "vkernel": vkernel,
            "api_version": 1,
            "engine": "kernel-data-plane",
        }))
        .map_err(|error| RpcError::new("ENCODE", error.to_string()))
    }

    fn handle_service(&mut self, method: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        match method {
            system_nexusdb_service::PING
            | system_nexusdb_service::STATS
            | system_nexusdb_service::SCHEMA_STATUS => self.context_json(method),
            system_nexusdb_service::RECORD_PUT | system_nexusdb_service::KV_SET => {
                let input = parse_json(payload)?;
                let table = json_str(&input, "table")?.unwrap_or_else(|| "items".into());
                let namespace = json_str(&input, "namespace")?;
                let key = decode_bytes(&input, "key")?
                    .ok_or_else(|| RpcError::new("BAD_REQUEST", "record_put requires key"))?;
                let value = decode_bytes(&input, "value")?
                    .ok_or_else(|| RpcError::new("BAD_REQUEST", "record_put requires value"))?;
                let schema_version = input
                    .get("schema_version")
                    .and_then(Value::as_u64)
                    .unwrap_or(1) as u32;
                self.data_payload(KernelDataOp::TablePut {
                    namespace,
                    table,
                    key,
                    schema_version,
                    value,
                })?;
                encode_json(&json!({"ok": true}))
            }
            system_nexusdb_service::RECORD_GET | system_nexusdb_service::KV_GET => {
                let input = parse_json(payload)?;
                let table = json_str(&input, "table")?.unwrap_or_else(|| "items".into());
                let namespace = json_str(&input, "namespace")?;
                let key = decode_bytes(&input, "key")?
                    .ok_or_else(|| RpcError::new("BAD_REQUEST", "record_get requires key"))?;
                match self.data_call(KernelDataOp::TableGet {
                    namespace,
                    table,
                    key,
                }) {
                    Ok(response) if response.ok => {
                        let value = response.payload.unwrap_or_default();
                        encode_json(&json!({
                            "found": true,
                            "value": String::from_utf8_lossy(&value),
                            "value_hex": hex_encode(&value),
                        }))
                    }
                    Ok(response) => {
                        let error = response.error.unwrap_or_else(|| {
                            clevis_plugin_sdk::clevis_kernel_api::DataError::new(
                                DataErrorCode::Engine,
                                "kernel data read failed",
                            )
                        });
                        if error.code == DataErrorCode::NotFound {
                            encode_json(&json!({"found": false, "value": "", "value_hex": ""}))
                        } else {
                            Err(RpcError::new(error.code.as_str(), error.message))
                        }
                    }
                    Err(error) => Err(error),
                }
            }
            system_nexusdb_service::RECORD_DELETE | system_nexusdb_service::KV_DELETE => {
                let input = parse_json(payload)?;
                let table = json_str(&input, "table")?.unwrap_or_else(|| "items".into());
                let namespace = json_str(&input, "namespace")?;
                let key = decode_bytes(&input, "key")?
                    .ok_or_else(|| RpcError::new("BAD_REQUEST", "record_delete requires key"))?;
                let payload = self.data_payload(KernelDataOp::TableDelete {
                    namespace,
                    table,
                    key,
                })?;
                let deleted = payload
                    .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
                    .unwrap_or(false);
                encode_json(&json!({"ok": true, "deleted": deleted}))
            }
            system_nexusdb_service::RECORD_LIST | system_nexusdb_service::KV_LIST => {
                let input = parse_json(payload)?;
                let table = json_str(&input, "table")?.unwrap_or_else(|| "items".into());
                let namespace = json_str(&input, "namespace")?;
                let prefix = decode_bytes(&input, "prefix")?.unwrap_or_default();
                let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(0) as u32;
                let payload = self.data_payload(KernelDataOp::TableList {
                    namespace,
                    table,
                    prefix,
                    limit,
                })?;
                let keys: Vec<Vec<u8>> = payload
                    .and_then(|bytes| bincode::deserialize(&bytes).ok())
                    .unwrap_or_default();
                let keys: Vec<String> = keys
                    .into_iter()
                    .map(|key| String::from_utf8_lossy(&key).into_owned())
                    .collect();
                encode_json(&json!({"keys": keys}))
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown kernel service method {other}"),
            )),
        }
    }
}

impl Plugin for NexusDbPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 =
        clevis_plugin_sdk::clevis_abi::CAP_SYNC | clevis_plugin_sdk::clevis_abi::CAP_KERNEL_SERVICE;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        let config: Config = if config.is_empty() {
            Config::default()
        } else {
            serde_json::from_slice(config)
                .map_err(|e| RpcError::new("CONFIG", format!("invalid nexusdb config: {e}")))?
        };
        let store =
            match config.data_dir {
                Some(data_dir) => {
                    let shards = config.shards.unwrap_or(1);
                    Some(Store::open_with_shards(&data_dir, shards).map_err(|e| {
                        RpcError::new("STORE_INIT", format!("open {data_dir}: {e}"))
                    })?)
                }
                None => None,
            };
        Ok(Self {
            host,
            store,
            next_request_id: 1,
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        if request.service == system_nexusdb_service::PATH {
            return self.handle_service(&request.method, &request.payload);
        }
        let service = request.service.clone();
        let method = request.method.clone();
        let store = self.legacy_store()?;
        match (service.as_str(), method.as_str()) {
            (system_nexusdb_host::PATH, system_nexusdb_host::GET) => {
                let request: HostGetRequest = decode_typed(&request.payload)?;
                let value = map_store(store.host_get(&request.key))?;
                let response = HostGetResponse {
                    found: value.is_some(),
                    value: value.unwrap_or_default(),
                };
                encode_typed(&response)
            }
            (system_nexusdb_host::PATH, system_nexusdb_host::SET) => {
                let request: HostSetRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.host_set(&request.key, &request.value))?;
                encode_typed(&ok)
            }
            (system_nexusdb_host::PATH, system_nexusdb_host::DELETE) => {
                let request: HostDeleteRequest = decode_typed(&request.payload)?;
                let deleted = map_store(store.host_delete(&request.key))?;
                encode_typed(&deleted)
            }
            (system_nexusdb_host::PATH, system_nexusdb_host::LIST) => {
                let request: HostListRequest = decode_typed(&request.payload)?;
                let keys = map_store(store.host_list(&request.prefix))?;
                encode_typed(&HostListResponse { keys })
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LOAD) => {
                let _request: ControlLoadRequest = decode_typed(&request.payload)?;
                let response = map_store(store.load_control())?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::PUT_PLUGIN) => {
                let request: PluginRecord = decode_typed(&request.payload)?;
                let ok = map_store(store.put_plugin(&request))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::DELETE_PLUGIN) => {
                let request: PluginIdRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.delete_plugin(&request.plugin_id))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_PATHS) => {
                let request: ReplacePathsRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.replace_paths(&request.plugin_id, &request.paths))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_ALL_PATHS) => {
                let request: ReplaceAllPathsRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.replace_all_paths(&request.paths))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_GRANTS) => {
                let request: ReplaceGrantsRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.replace_grants(&request.grants))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::APPEND_SNAPSHOT) => {
                let request: AppendSnapshotRequest = decode_typed(&request.payload)?;
                let response = map_store(store.append_snapshot(
                    request.timestamp_ms,
                    &request.reason,
                    &request.payload,
                ))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LATEST_SNAPSHOT) => {
                let _request: LatestSnapshotRequest = decode_typed(&request.payload)?;
                let response = map_store(store.latest_snapshot())?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::GET_SNAPSHOT) => {
                let request: SnapshotSeqRequest = decode_typed(&request.payload)?;
                let response = map_store(store.get_snapshot(request.seq))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LIST_SNAPSHOTS) => {
                let request: ListSnapshotsRequest = decode_typed(&request.payload)?;
                let snapshots = map_store(store.list_snapshots(request.limit))?;
                encode_typed(&ListSnapshotsResponse { snapshots })
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::APPEND_AUDIT) => {
                let request: AuditAppendRequest = decode_typed(&request.payload)?;
                let response = map_store(store.append_audit(&request))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LIST_AUDIT) => {
                let request: AuditListRequest = decode_typed(&request.payload)?;
                let events = map_store(store.list_audit(&request))?;
                encode_typed(&AuditListResponse { events })
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LOAD_APPLIED) => {
                let request: AppliedLoadRequest = decode_typed(&request.payload)?;
                let response = map_store(store.load_applied(&request))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_APPLIED) => {
                let request: AppliedReplaceRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.replace_applied(&request))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LOAD_SCOPE_POLICIES) => {
                let _request: ScopePoliciesLoadRequest = decode_typed(&request.payload)?;
                let response = map_store(store.load_scope_policies())?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::PUT_SCOPE_POLICY) => {
                let request: ScopePolicyRecord = decode_typed(&request.payload)?;
                let ok = map_store(store.put_scope_policy(&request))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::DELETE_SCOPE_POLICY) => {
                let request: ScopeKeyRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.delete_scope_policy(&request.scope))?;
                encode_typed(&ok)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::PUT) => {
                let request: RecordPutRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.record_put(
                    &request.namespace,
                    &request.key,
                    request.schema_version,
                    &request.payload,
                ))?;
                encode_typed(&ok)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::GET) => {
                let request: RecordGetRequest = decode_typed(&request.payload)?;
                let response = map_store(store.record_get(&request.namespace, &request.key))?;
                encode_typed(&response)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::DELETE) => {
                let request: RecordDeleteRequest = decode_typed(&request.payload)?;
                let deleted = map_store(store.record_delete(&request.namespace, &request.key))?;
                encode_typed(&deleted)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::LIST) => {
                let request: RecordListRequest = decode_typed(&request.payload)?;
                let keys = map_store(store.record_list(&request.namespace, &request.prefix))?;
                encode_typed(&RecordListResponse { keys })
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::GET) => {
                let request: KvGetRequest = decode_typed(&request.payload)?;
                let value = map_store(store.kv_get(&request.namespace, &request.key))?;
                let response = KvGetResponse {
                    found: value.is_some(),
                    value: value.unwrap_or_default(),
                };
                encode_typed(&response)
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::SET) => {
                let request: KvSetRequest = decode_typed(&request.payload)?;
                let ok = map_store(store.kv_set(&request.namespace, &request.key, &request.value))?;
                encode_typed(&ok)
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::DELETE) => {
                let request: KvDeleteRequest = decode_typed(&request.payload)?;
                let deleted = map_store(store.kv_delete(&request.namespace, &request.key))?;
                encode_typed(&deleted)
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::LIST) => {
                let request: KvListRequest = decode_typed(&request.payload)?;
                let keys = map_store(store.kv_list(&request.namespace, &request.prefix))?;
                encode_typed(&KvListResponse { keys })
            }
            (system_nexusdb_admin::PATH, system_nexusdb_admin::FLUSH) => {
                let _request: FlushRequest = decode_typed(&request.payload)?;
                map_store(store.flush())?;
                encode_typed(&true)
            }
            (system_nexusdb_admin::PATH, system_nexusdb_admin::STATS) => {
                let _request: StatsRequest = decode_typed(&request.payload)?;
                let response = map_store(store.stats())?;
                encode_typed(&response)
            }
            (system_nexusdb_admin::PATH, system_nexusdb_admin::SCHEMA) => {
                let _request: SchemaStatusRequest = decode_typed(&request.payload)?;
                let response = map_store(store.schema_status())?;
                encode_typed(&response)
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown nexusdb method")),
        }
    }

    fn deactivate(&mut self) {
        if let Some(store) = &self.store {
            let _ = store.flush();
        }
    }
}

fn parse_json(payload: &[u8]) -> Result<Value, RpcError> {
    if payload.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(payload)
        .map_err(|error| RpcError::new("BAD_REQUEST", format!("invalid JSON payload: {error}")))
}

fn encode_json(value: &Value) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

fn json_str(input: &Value, key: &str) -> Result<Option<String>, RpcError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(RpcError::new(
            "BAD_REQUEST",
            format!("field {key} must be a string"),
        )),
    }
}

fn decode_bytes(input: &Value, key: &str) -> Result<Option<Vec<u8>>, RpcError> {
    if let Some(Value::String(text)) = input.get(key) {
        return Ok(Some(text.as_bytes().to_vec()));
    }
    let hex_key = format!("{key}_hex");
    if let Some(Value::String(hex)) = input.get(&hex_key) {
        return hex_decode(hex)
            .map(Some)
            .map_err(|error| RpcError::new("BAD_REQUEST", format!("invalid {hex_key}: {error}")));
    }
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => Err(RpcError::new(
            "BAD_REQUEST",
            format!("field {key} must be a string"),
        )),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let value = |byte: u8| -> Result<u8, String> {
        match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            b'A'..=b'F' => Ok(byte - b'A' + 10),
            _ => Err("invalid hex character".into()),
        }
    };
    for pair in bytes.chunks(2) {
        out.push((value(pair[0])? << 4) | value(pair[1])?);
    }
    Ok(out)
}

fn map_store<T>(result: Result<T, StoreError>) -> Result<T, RpcError> {
    result.map_err(|error| RpcError::new("STORE", error.to_string()))
}

export_plugin!(NexusDbPlugin, "nexusdb", "0.1.0");
