#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

mod store;

use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{decode_typed, encode_typed, RpcError, RpcRequest};
use rpc::provides::{
    system_nexusdb_admin, system_nexusdb_control, system_nexusdb_host, system_nexusdb_kv,
    system_nexusdb_record,
};
use rpc::types::*;
use serde::Deserialize;
use store::{Store, StoreError};

#[derive(Debug, Default, Deserialize)]
struct Config {
    data_dir: Option<String>,
    shards: Option<usize>,
}

struct NexusDbPlugin {
    _host: HostContext,
    store: Store,
}

impl Plugin for NexusDbPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        let config: Config = if config.is_empty() {
            Config::default()
        } else {
            serde_json::from_slice(config)
                .map_err(|e| RpcError::new("CONFIG", format!("invalid nexusdb config: {e}")))?
        };
        let data_dir = config
            .data_dir
            .unwrap_or_else(|| ".clevis-data".to_string());
        let shards = config.shards.unwrap_or(1);
        let store = Store::open_with_shards(&data_dir, shards)
            .map_err(|e| RpcError::new("STORE_INIT", format!("open {data_dir}: {e}")))?;
        Ok(Self { _host: host, store })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            (system_nexusdb_host::PATH, system_nexusdb_host::GET) => {
                let request: HostGetRequest = decode_typed(&request.payload)?;
                let value = map_store(self.store.host_get(&request.key))?;
                let response = HostGetResponse {
                    found: value.is_some(),
                    value: value.unwrap_or_default(),
                };
                encode_typed(&response)
            }
            (system_nexusdb_host::PATH, system_nexusdb_host::SET) => {
                let request: HostSetRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.host_set(&request.key, &request.value))?;
                encode_typed(&ok)
            }
            (system_nexusdb_host::PATH, system_nexusdb_host::DELETE) => {
                let request: HostDeleteRequest = decode_typed(&request.payload)?;
                let deleted = map_store(self.store.host_delete(&request.key))?;
                encode_typed(&deleted)
            }
            (system_nexusdb_host::PATH, system_nexusdb_host::LIST) => {
                let request: HostListRequest = decode_typed(&request.payload)?;
                let keys = map_store(self.store.host_list(&request.prefix))?;
                encode_typed(&HostListResponse { keys })
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LOAD) => {
                let _request: ControlLoadRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.load_control())?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::PUT_PLUGIN) => {
                let request: PluginRecord = decode_typed(&request.payload)?;
                let ok = map_store(self.store.put_plugin(&request))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::DELETE_PLUGIN) => {
                let request: PluginIdRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.delete_plugin(&request.plugin_id))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_PATHS) => {
                let request: ReplacePathsRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.replace_paths(&request.plugin_id, &request.paths))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_ALL_PATHS) => {
                let request: ReplaceAllPathsRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.replace_all_paths(&request.paths))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_GRANTS) => {
                let request: ReplaceGrantsRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.replace_grants(&request.grants))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::APPEND_SNAPSHOT) => {
                let request: AppendSnapshotRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.append_snapshot(
                    request.timestamp_ms,
                    &request.reason,
                    &request.payload,
                ))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LATEST_SNAPSHOT) => {
                let _request: LatestSnapshotRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.latest_snapshot())?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::GET_SNAPSHOT) => {
                let request: SnapshotSeqRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.get_snapshot(request.seq))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LIST_SNAPSHOTS) => {
                let request: ListSnapshotsRequest = decode_typed(&request.payload)?;
                let snapshots = map_store(self.store.list_snapshots(request.limit))?;
                encode_typed(&ListSnapshotsResponse { snapshots })
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::APPEND_AUDIT) => {
                let request: AuditAppendRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.append_audit(&request))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LIST_AUDIT) => {
                let request: AuditListRequest = decode_typed(&request.payload)?;
                let events = map_store(self.store.list_audit(&request))?;
                encode_typed(&AuditListResponse { events })
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LOAD_APPLIED) => {
                let request: AppliedLoadRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.load_applied(&request))?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::REPLACE_APPLIED) => {
                let request: AppliedReplaceRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.replace_applied(&request))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::LOAD_SCOPE_POLICIES) => {
                let _request: ScopePoliciesLoadRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.load_scope_policies())?;
                encode_typed(&response)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::PUT_SCOPE_POLICY) => {
                let request: ScopePolicyRecord = decode_typed(&request.payload)?;
                let ok = map_store(self.store.put_scope_policy(&request))?;
                encode_typed(&ok)
            }
            (system_nexusdb_control::PATH, system_nexusdb_control::DELETE_SCOPE_POLICY) => {
                let request: ScopeKeyRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.delete_scope_policy(&request.scope))?;
                encode_typed(&ok)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::PUT) => {
                let request: RecordPutRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.record_put(
                    &request.namespace,
                    &request.key,
                    request.schema_version,
                    &request.payload,
                ))?;
                encode_typed(&ok)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::GET) => {
                let request: RecordGetRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.record_get(&request.namespace, &request.key))?;
                encode_typed(&response)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::DELETE) => {
                let request: RecordDeleteRequest = decode_typed(&request.payload)?;
                let deleted =
                    map_store(self.store.record_delete(&request.namespace, &request.key))?;
                encode_typed(&deleted)
            }
            (system_nexusdb_record::PATH, system_nexusdb_record::LIST) => {
                let request: RecordListRequest = decode_typed(&request.payload)?;
                let keys = map_store(self.store.record_list(&request.namespace, &request.prefix))?;
                encode_typed(&RecordListResponse { keys })
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::GET) => {
                let request: KvGetRequest = decode_typed(&request.payload)?;
                let value = map_store(self.store.kv_get(&request.namespace, &request.key))?;
                let response = KvGetResponse {
                    found: value.is_some(),
                    value: value.unwrap_or_default(),
                };
                encode_typed(&response)
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::SET) => {
                let request: KvSetRequest = decode_typed(&request.payload)?;
                let ok = map_store(self.store.kv_set(
                    &request.namespace,
                    &request.key,
                    &request.value,
                ))?;
                encode_typed(&ok)
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::DELETE) => {
                let request: KvDeleteRequest = decode_typed(&request.payload)?;
                let deleted = map_store(self.store.kv_delete(&request.namespace, &request.key))?;
                encode_typed(&deleted)
            }
            (system_nexusdb_kv::PATH, system_nexusdb_kv::LIST) => {
                let request: KvListRequest = decode_typed(&request.payload)?;
                let keys = map_store(self.store.kv_list(&request.namespace, &request.prefix))?;
                encode_typed(&KvListResponse { keys })
            }
            (system_nexusdb_admin::PATH, system_nexusdb_admin::FLUSH) => {
                let _request: FlushRequest = decode_typed(&request.payload)?;
                map_store(self.store.flush())?;
                encode_typed(&true)
            }
            (system_nexusdb_admin::PATH, system_nexusdb_admin::STATS) => {
                let _request: StatsRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.stats())?;
                encode_typed(&response)
            }
            (system_nexusdb_admin::PATH, system_nexusdb_admin::SCHEMA) => {
                let _request: SchemaStatusRequest = decode_typed(&request.payload)?;
                let response = map_store(self.store.schema_status())?;
                encode_typed(&response)
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown nexusdb method")),
        }
    }

    fn deactivate(&mut self) {
        let _ = self.store.flush();
    }
}

fn map_store<T>(result: Result<T, StoreError>) -> Result<T, RpcError> {
    result.map_err(|error| RpcError::new("STORE", error.to_string()))
}

export_plugin!(NexusDbPlugin, "nexusdb", "0.1.0");
