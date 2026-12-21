use clevis_core::{config_key, Runtime, StateStore};
use clevis_rpc::{
    decode_typed, encode_typed, AppliedLoadRequest, AppliedLoadResponse, AppliedReplaceRequest,
    AppliedResourceRecord, AuditAppendRequest, AuditAppendResponse, AuditEvent, AuditListRequest,
    AuditListResponse, RpcRequest, RPC_VERSION,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

pub const HOST_SERVICE: &str = "/system/nexusdb/host";
pub const CONTROL_SERVICE: &str = "/system/nexusdb/control";
pub const RECORD_SERVICE: &str = "/system/nexusdb/record";
pub const KV_SERVICE: &str = "/system/nexusdb/kv";
pub const ADMIN_SERVICE: &str = "/system/nexusdb/admin";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostGetRequest {
    pub key: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostGetResponse {
    pub found: bool,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostSetRequest {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostDeleteRequest {
    pub key: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostListRequest {
    pub prefix: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostListResponse {
    pub keys: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginRecord {
    pub plugin_id: String,
    pub version: String,
    pub mount: Option<String>,
    pub manifest_path: String,
    pub library_path: String,
    pub enabled: bool,
    pub auto_load: bool,
    pub artifact_hash: String,
    pub state_schema: u32,
    pub priority: u32,
    pub concurrency: u32,
    pub declared_mount: Option<String>,
    pub trust_class: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopePolicyRecord {
    pub scope: String,
    pub required_trust: String,
    pub default_grants: Vec<String>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopePoliciesLoadRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopePoliciesLoadResponse {
    pub policies: Vec<ScopePolicyRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopeKeyRequest {
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PathRecord {
    pub path: String,
    pub plugin_id: String,
    pub kind: String,
    pub version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GrantRecord {
    pub plugin_id: String,
    pub services: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlLoadRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlLoadResponse {
    pub plugins: Vec<PluginRecord>,
    pub paths: Vec<PathRecord>,
    pub grants: Vec<GrantRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginIdRequest {
    pub plugin_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplacePathsRequest {
    pub plugin_id: String,
    pub paths: Vec<PathRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplaceAllPathsRequest {
    pub paths: Vec<PathRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplaceGrantsRequest {
    pub grants: Vec<GrantRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppendSnapshotRequest {
    pub timestamp_ms: u64,
    pub reason: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppendSnapshotResponse {
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LatestSnapshotRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotSeqRequest {
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotResponse {
    pub found: bool,
    pub seq: u64,
    pub timestamp_ms: u64,
    pub reason: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListSnapshotsRequest {
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListSnapshotsResponse {
    pub snapshots: Vec<SnapshotMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordPutRequest {
    pub namespace: String,
    pub key: String,
    pub schema_version: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordGetRequest {
    pub namespace: String,
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordGetResponse {
    pub found: bool,
    pub schema_version: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordDeleteRequest {
    pub namespace: String,
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordListRequest {
    pub namespace: String,
    pub prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordListResponse {
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KvGetRequest {
    pub namespace: String,
    pub key: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KvGetResponse {
    pub found: bool,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KvSetRequest {
    pub namespace: String,
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KvDeleteRequest {
    pub namespace: String,
    pub key: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KvListRequest {
    pub namespace: String,
    pub prefix: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KvListResponse {
    pub keys: Vec<Vec<u8>>,
}

pub fn invoke_typed<T: Serialize, R: DeserializeOwned>(
    runtime: &Arc<Runtime>,
    caller: &str,
    service: &str,
    method: &str,
    request: &T,
) -> Result<R, String> {
    call_rpc(runtime, caller, service, method, request, 1)
}

fn call_rpc<T: Serialize, R: DeserializeOwned>(
    runtime: &Arc<Runtime>,
    caller: &str,
    service: &str,
    method: &str,
    request: &T,
    id: u64,
) -> Result<R, String> {
    let payload = encode_typed(request).map_err(|error| error.to_string())?;
    let request = RpcRequest {
        version: RPC_VERSION,
        id,
        service: service.to_string(),
        method: method.to_string(),
        payload,
    };
    let response = runtime
        .invoke(caller, request)
        .map_err(|error| error.to_string())?;
    if response.ok {
        decode_typed(&response.payload).map_err(|error| error.to_string())
    } else {
        Err(response
            .error
            .map(|error| format!("{}: {}", error.code, error.message))
            .unwrap_or_else(|| "rpc failed".into()))
    }
}

#[derive(Default)]
pub struct PluginStateStore {
    runtime: OnceLock<Weak<Runtime>>,
    next_id: AtomicU64,
}

impl PluginStateStore {
    pub fn bind(&self, runtime: &Arc<Runtime>) {
        let _ = self.runtime.set(Arc::downgrade(runtime));
    }

    fn call<T: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        request: &T,
    ) -> Result<R, String> {
        let runtime = self
            .runtime
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "state adapter runtime is not bound".to_string())?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        call_rpc(&runtime, "host", HOST_SERVICE, method, request, id)
    }

    pub fn get_config(&self, plugin_id: &str) -> Result<Option<Vec<u8>>, String> {
        StateStore::get(self, &config_key(plugin_id))
    }

    pub fn set_config(&self, plugin_id: &str, value: &[u8]) -> Result<(), String> {
        StateStore::set(self, &config_key(plugin_id), value)
    }
}

impl StateStore for PluginStateStore {
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let response: HostGetResponse = self.call("get", &HostGetRequest { key: key.to_vec() })?;
        Ok(if response.found {
            Some(response.value)
        } else {
            None
        })
    }

    fn set(&self, key: &[u8], value: &[u8]) -> Result<(), String> {
        let ok: bool = self.call(
            "set",
            &HostSetRequest {
                key: key.to_vec(),
                value: value.to_vec(),
            },
        )?;
        if ok {
            Ok(())
        } else {
            Err("state set returned false".into())
        }
    }

    fn delete(&self, key: &[u8]) -> Result<bool, String> {
        self.call("delete", &HostDeleteRequest { key: key.to_vec() })
    }

    fn list_prefix(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        let response: HostListResponse = self.call(
            "list",
            &HostListRequest {
                prefix: prefix.to_vec(),
            },
        )?;
        Ok(response.keys)
    }
}

#[derive(Default)]
pub struct ControlPlaneClient {
    runtime: OnceLock<Weak<Runtime>>,
    next_id: AtomicU64,
}

impl ControlPlaneClient {
    pub fn bind(&self, runtime: &Arc<Runtime>) {
        let _ = self.runtime.set(Arc::downgrade(runtime));
    }

    fn call<T: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        request: &T,
    ) -> Result<R, String> {
        let runtime = self
            .runtime
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "control plane runtime is not bound".to_string())?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        call_rpc(&runtime, "host", CONTROL_SERVICE, method, request, id)
    }

    pub fn load(&self) -> Result<ControlLoadResponse, String> {
        self.call("load", &ControlLoadRequest {})
    }

    pub fn load_scope_policies(&self) -> Result<Vec<ScopePolicyRecord>, String> {
        let response: ScopePoliciesLoadResponse =
            self.call("load_scope_policies", &ScopePoliciesLoadRequest {})?;
        Ok(response.policies)
    }

    pub fn put_scope_policy(&self, policy: &ScopePolicyRecord) -> Result<bool, String> {
        self.call("put_scope_policy", policy)
    }

    pub fn delete_scope_policy(&self, scope: &str) -> Result<bool, String> {
        self.call(
            "delete_scope_policy",
            &ScopeKeyRequest {
                scope: scope.to_string(),
            },
        )
    }

    pub fn put_plugin(&self, record: &PluginRecord) -> Result<bool, String> {
        self.call("put_plugin", record)
    }

    pub fn delete_plugin(&self, plugin_id: &str) -> Result<bool, String> {
        self.call(
            "delete_plugin",
            &PluginIdRequest {
                plugin_id: plugin_id.to_string(),
            },
        )
    }

    pub fn replace_paths(&self, plugin_id: &str, paths: &[PathRecord]) -> Result<bool, String> {
        self.call(
            "replace_paths",
            &ReplacePathsRequest {
                plugin_id: plugin_id.to_string(),
                paths: paths.to_vec(),
            },
        )
    }

    pub fn replace_all_paths(&self, paths: &[PathRecord]) -> Result<bool, String> {
        self.call(
            "replace_all_paths",
            &ReplaceAllPathsRequest {
                paths: paths.to_vec(),
            },
        )
    }

    pub fn replace_grants(&self, grants: &[GrantRecord]) -> Result<bool, String> {
        self.call(
            "replace_grants",
            &ReplaceGrantsRequest {
                grants: grants.to_vec(),
            },
        )
    }

    pub fn append_snapshot(
        &self,
        timestamp_ms: u64,
        reason: &str,
        payload: &[u8],
    ) -> Result<u64, String> {
        let response: AppendSnapshotResponse = self.call(
            "append_snapshot",
            &AppendSnapshotRequest {
                timestamp_ms,
                reason: reason.to_string(),
                payload: payload.to_vec(),
            },
        )?;
        Ok(response.seq)
    }

    pub fn latest_snapshot(&self) -> Result<Option<SnapshotResponse>, String> {
        let response: SnapshotResponse = self.call("latest_snapshot", &LatestSnapshotRequest {})?;
        Ok(if response.found { Some(response) } else { None })
    }

    pub fn get_snapshot(&self, seq: u64) -> Result<Option<SnapshotResponse>, String> {
        let response: SnapshotResponse = self.call("get_snapshot", &SnapshotSeqRequest { seq })?;
        Ok(if response.found { Some(response) } else { None })
    }

    pub fn list_snapshots(&self, limit: u32) -> Result<Vec<SnapshotMeta>, String> {
        let response: ListSnapshotsResponse =
            self.call("list_snapshots", &ListSnapshotsRequest { limit })?;
        Ok(response.snapshots)
    }

    pub fn append_audit(
        &self,
        timestamp_ms: u64,
        actor: &str,
        action: &str,
        target: &str,
        outcome: &str,
        detail: &str,
    ) -> Result<u64, String> {
        let response: AuditAppendResponse = self.call(
            "append_audit",
            &AuditAppendRequest {
                timestamp_ms,
                actor: actor.to_string(),
                action: action.to_string(),
                target: target.to_string(),
                outcome: outcome.to_string(),
                detail: detail.to_string(),
            },
        )?;
        Ok(response.seq)
    }

    pub fn list_audit(
        &self,
        limit: u32,
        plugin_id: Option<String>,
        action: Option<String>,
    ) -> Result<Vec<AuditEvent>, String> {
        let response: AuditListResponse = self.call(
            "list_audit",
            &AuditListRequest {
                limit,
                plugin_id,
                action,
            },
        )?;
        Ok(response.events)
    }

    pub fn load_applied(&self) -> Result<Vec<AppliedResourceRecord>, String> {
        let response: AppliedLoadResponse = self.call("load_applied", &AppliedLoadRequest {})?;
        Ok(response.resources)
    }

    pub fn replace_applied(
        &self,
        namespace: &str,
        resources: &[AppliedResourceRecord],
    ) -> Result<bool, String> {
        self.call(
            "replace_applied",
            &AppliedReplaceRequest {
                namespace: namespace.to_string(),
                resources: resources.to_vec(),
            },
        )
    }
}
