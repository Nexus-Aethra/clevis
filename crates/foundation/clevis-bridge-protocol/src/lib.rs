//! Wire protocol shared by `clevis-core` (host), the `plugin-bridge` system
//! plugin and the out-of-process `clevis-worker`.
//!
//! The same length-prefixed framing carries three logical conversations:
//! - host -> plugin-bridge control/RPC proxy requests (`HostRequest`),
//! - plugin-bridge -> worker commands (`WorkerCommand`),
//! - worker -> plugin-bridge host callbacks (`BridgeHostCall`).
//!
//! All payloads are bincode encoded. Large responses are framed up to
//! `MAX_FRAME_BYTES`.

use clevis_abi::{
    STATUS_CANCELLED, STATUS_ERROR, STATUS_NOT_FOUND, STATUS_OK, STATUS_PERMISSION_DENIED,
    STATUS_TIMEOUT, STATUS_UNAVAILABLE,
};
use clevis_rpc::{
    InterfaceCatalogEntry, RpcError, RpcRequest, RpcResponse, StreamHandle, TaskHandle,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

pub const BRIDGE_PROTOCOL_VERSION: u32 = 1;
pub const BRIDGE_PLUGIN_ID: &str = "plugin-bridge";
pub const BRIDGE_MOUNT: &str = "/system/plugin-bridge";
pub const BRIDGE_CONTROL_SERVICE: &str = "/system/plugin-bridge/control";
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_GROUP_PREFIX: &str = "group:";

/// Where a plugin generation executes. `Local` is the historical in-process
/// backend; `Group(id)` runs inside the worker process owned by `group:id`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionTarget {
    #[default]
    Local,
    Group(String),
}

impl ExecutionTarget {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed == "local" {
            return Ok(Self::Local);
        }
        if let Some(group) = trimmed.strip_prefix(DEFAULT_GROUP_PREFIX) {
            validate_group_id(group)?;
            return Ok(Self::Group(group.to_string()));
        }
        Err(format!(
            "invalid execution target {raw:?}; expected `local` or `group:<id>`"
        ))
    }

    pub fn policy_string(&self) -> String {
        match self {
            Self::Local => "local".to_string(),
            Self::Group(group) => format!("{DEFAULT_GROUP_PREFIX}{group}"),
        }
    }

    pub fn group(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Group(group) => Some(group),
        }
    }
}

pub fn validate_group_id(group: &str) -> Result<(), String> {
    if group.is_empty() || group.len() > 64 {
        return Err("group id must be 1..=64 characters".into());
    }
    if !group
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(format!("invalid group id: {group:?}"));
    }
    Ok(())
}

/// Path execution policy persisted by `plugin-bridge`. Rules use longest
/// segment-boundary prefix matching; the default is always `local`, so an
/// empty policy leaves existing behaviour untouched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPolicy {
    pub epoch: u64,
    pub default_target: ExecutionTarget,
    pub path_rules: BTreeMap<String, ExecutionTarget>,
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            epoch: 0,
            default_target: ExecutionTarget::Local,
            path_rules: BTreeMap::new(),
        }
    }
}

impl ExecutionPolicy {
    pub fn validate(&self) -> Result<Self, String> {
        let mut normalized = Self {
            epoch: self.epoch,
            default_target: self.default_target.clone(),
            path_rules: BTreeMap::new(),
        };
        for (path, target) in &self.path_rules {
            let path = normalize_policy_path(path)?;
            if path == "/" {
                return Err("execution policy cannot target the root path".into());
            }
            normalized.path_rules.insert(path, target.clone());
        }
        Ok(normalized)
    }

    pub fn with_rule(mut self, path: &str, target: ExecutionTarget) -> Result<Self, String> {
        let path = normalize_policy_path(path)?;
        if path == "/" {
            return Err("execution policy cannot target the root path".into());
        }
        self.path_rules.insert(path, target);
        Ok(self)
    }

    pub fn without_rule(mut self, path: &str) -> Result<Self, String> {
        let path = normalize_policy_path(path)?;
        self.path_rules.remove(&path);
        Ok(self)
    }

    /// Longest matching rule for one path. Matching stops on path segment
    /// boundaries, so `/demo/a` does not cover `/demo/ab`.
    pub fn target_for_path(&self, path: &str) -> ExecutionTarget {
        let Some(path) = clevis_manifest::normalize_path(path) else {
            return self.default_target.clone();
        };
        let mut best: Option<(usize, &ExecutionTarget)> = None;
        for (rule, target) in &self.path_rules {
            if !clevis_manifest::is_path_within(rule, &path) {
                continue;
            }
            let len = rule.len();
            if best.map(|(current, _)| len > current).unwrap_or(true) {
                best = Some((len, target));
            }
        }
        best.map(|(_, target)| target.clone())
            .unwrap_or_else(|| self.default_target.clone())
    }

    /// Resolves all service paths of one plugin to a single execution target.
    /// The most specific matching rule wins; equally specific rules that
    /// disagree are rejected as a policy conflict.
    pub fn target_for_paths(&self, paths: &[String]) -> Result<ExecutionTarget, String> {
        let mut selected: Option<(usize, ExecutionTarget)> = None;
        for path in paths {
            let Some(normalized) = clevis_manifest::normalize_path(path) else {
                continue;
            };
            let mut best_len = 0usize;
            let mut best_target: Option<&ExecutionTarget> = None;
            for (rule, target) in &self.path_rules {
                if clevis_manifest::is_path_within(rule, &normalized)
                    && (best_target.is_none() || rule.len() > best_len)
                {
                    best_len = rule.len();
                    best_target = Some(target);
                }
            }
            let target = best_target
                .cloned()
                .unwrap_or_else(|| self.default_target.clone());
            match &selected {
                Some((current_len, current)) => {
                    if best_len > *current_len {
                        selected = Some((best_len, target));
                    } else if best_len == *current_len && current != &target {
                        return Err(format!(
                            "conflicting execution targets for {normalized}: {} vs {}",
                            current.policy_string(),
                            target.policy_string()
                        ));
                    }
                }
                None => selected = Some((best_len, target)),
            }
        }
        Ok(selected
            .map(|(_, target)| target)
            .unwrap_or_else(|| self.default_target.clone()))
    }
}

pub fn normalize_policy_path(raw: &str) -> Result<String, String> {
    let normalized = clevis_manifest::normalize_path(raw)
        .ok_or_else(|| format!("invalid policy path: {raw:?}"))?;
    Ok(normalized)
}

/// Everything a worker needs to load one plugin generation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemotePluginSpec {
    pub plugin_id: String,
    pub version: String,
    pub library_path: String,
    pub artifact_hash: String,
    pub interface_hash: u64,
    pub state_schema: u32,
    pub concurrency: u32,
    pub config: Vec<u8>,
    pub services: Vec<String>,
    pub logical_services: Vec<String>,
    pub imports: Vec<String>,
    pub interfaces: Vec<InterfaceCatalogEntry>,
    pub generation_id: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteReady {
    pub plugin_id: String,
    pub group: String,
    pub capabilities: u64,
    pub worker_pid: Option<u32>,
    pub worker_epoch: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkerLoadReady {
    pub capabilities: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum HostRequest {
    Ping,
    EnsureRemote {
        group: String,
        spec: RemotePluginSpec,
    },
    RemoveRemote {
        plugin_id: String,
        generation_id: u64,
    },
    Invoke {
        plugin_id: String,
        generation_id: u64,
        caller_id: String,
        request: RpcRequest,
    },
    Stream {
        plugin_id: String,
        generation_id: u64,
        caller_id: String,
        request: RpcRequest,
    },
    Health {
        plugin_id: String,
        generation_id: u64,
    },
    MigrateState {
        plugin_id: String,
        generation_id: u64,
        from_schema: u32,
        to_schema: u32,
        snapshot: Vec<u8>,
    },
    Close {
        plugin_id: String,
        generation_id: u64,
        reason: String,
        payload: Vec<u8>,
    },
    UnloadAll,
    GetPolicy,
    SetPolicy {
        policy: ExecutionPolicy,
    },
    Status,
    RestartGroup {
        group_id: String,
    },
    StopGroup {
        group_id: String,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WorkerCommand {
    Load {
        spec: RemotePluginSpec,
    },
    Unload {
        plugin_id: String,
    },
    Invoke {
        plugin_id: String,
        caller_id: String,
        request: RpcRequest,
    },
    Stream {
        plugin_id: String,
        caller_id: String,
        request: RpcRequest,
    },
    Health {
        plugin_id: String,
    },
    MigrateState {
        plugin_id: String,
        from_schema: u32,
        to_schema: u32,
        snapshot: Vec<u8>,
    },
    Shutdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum BridgeHostOp {
    Invoke(RpcRequest),
    InvokeAsync(RpcRequest),
    TaskAwait {
        task_id: TaskHandle,
    },
    TaskStatus {
        task_id: TaskHandle,
    },
    TaskCancel {
        task_id: TaskHandle,
    },
    OpenStream(RpcRequest),
    StreamNext {
        stream_id: StreamHandle,
    },
    StreamCancel {
        stream_id: StreamHandle,
    },
    EventPublish {
        topic: String,
        payload: Vec<u8>,
    },
    EventSubscribe {
        topic: String,
    },
    EventPoll {
        subscription_id: u64,
        timeout_ms: u64,
    },
    EventUnsubscribe {
        subscription_id: u64,
    },
    StateGet {
        key: Vec<u8>,
    },
    StateSet {
        key: Vec<u8>,
        value: Vec<u8>,
    },
    StateDelete {
        key: Vec<u8>,
    },
    CallerMount {
        caller_id: String,
    },
    Status,
    Permissions,
    PluginMounts,
    Reload,
    WorkerEpoch,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BridgeHostCall {
    pub plugin_id: String,
    pub generation_id: u64,
    pub worker_epoch: u64,
    pub call_id: u64,
    pub op: BridgeHostOp,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BridgeHostResult {
    pub status: i32,
    pub payload: Vec<u8>,
}

impl BridgeHostResult {
    pub fn ok(payload: Vec<u8>) -> Self {
        Self {
            status: STATUS_OK,
            payload,
        }
    }

    pub fn status(status: i32) -> Self {
        Self {
            status,
            payload: Vec::new(),
        }
    }

    pub fn error(message: impl AsRef<str>) -> Self {
        Self {
            status: STATUS_ERROR,
            payload: message.as_ref().as_bytes().to_vec(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroupInfo {
    pub group_id: String,
    pub state: String,
    pub pid: Option<u32>,
    pub worker_generation: u64,
    pub restarts: u64,
    pub plugins: Vec<String>,
    pub requests: u64,
    pub failures: u64,
    pub last_error: Option<String>,
    pub started_at_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BridgeStatus {
    pub protocol: u32,
    pub epoch: u64,
    pub policy: ExecutionPolicy,
    pub groups: Vec<GroupInfo>,
    pub worker_path: String,
    pub socket_path: String,
    pub shutting_down: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ClientMessage {
    HostHello {
        protocol: u32,
        token: String,
    },
    HostRequest {
        id: u64,
        request: HostRequest,
    },
    WorkerHello {
        protocol: u32,
        group_id: String,
        worker_id: String,
        pid: u32,
        token: String,
    },
    WorkerReply {
        id: u64,
        result: Result<Vec<u8>, RpcError>,
    },
    WorkerHostCall {
        id: u64,
        call: BridgeHostCall,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ServerMessage {
    HelloAck {
        protocol: u32,
    },
    HostResponse {
        id: u64,
        result: Result<Vec<u8>, RpcError>,
    },
    WorkerCommand {
        id: u64,
        command: WorkerCommand,
    },
    HostCallResponse {
        id: u64,
        result: BridgeHostResult,
    },
}

pub fn write_frame<T: Serialize>(writer: &mut impl Write, message: &T) -> io::Result<()> {
    let bytes = bincode::serialize(message).map_err(|error| io::Error::other(error.to_string()))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "bridge frame {} bytes exceeds limit {}",
                bytes.len(),
                MAX_FRAME_BYTES
            ),
        ));
    }
    let len = bytes.len() as u32;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

pub fn read_frame<T: DeserializeOwned>(reader: &mut impl Read) -> io::Result<Option<T>> {
    let mut len_bytes = [0u8; 4];
    let first = reader.read(&mut len_bytes[..1])?;
    if first == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut len_bytes[1..])?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid bridge frame length {len}"),
        ));
    }
    let mut bytes = vec![0u8; len];
    reader.read_exact(&mut bytes)?;
    bincode::deserialize(&bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

fn bridge_error(code: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(code, message)
}

fn io_error(error: impl std::fmt::Display) -> RpcError {
    bridge_error("BRIDGE_IO", error.to_string())
}

fn decode<T: DeserializeOwned>(bytes: &[u8], label: &str) -> Result<T, RpcError> {
    bincode::deserialize(bytes)
        .map_err(|error| bridge_error("BRIDGE_DECODE", format!("{label}: {error}")))
}

/// Client used by the host runtime to reach the `plugin-bridge` system plugin.
/// A bidirectional byte stream used by the bridge client. On Unix this is a
/// connected `UnixStream`; the combined trait lets the client keep one
/// `Read + Write` signature without naming the platform socket type.
trait IoStream: Read + Write {}
impl<T: Read + Write> IoStream for T {}

/// It opens a fresh connection per request; worker connections are long-lived
/// and handled inside `plugin-bridge`.
#[derive(Clone, Debug)]
pub struct BridgeClient {
    socket_path: PathBuf,
    token: String,
}

impl BridgeClient {
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            token: String::new(),
        }
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = token.into();
        self
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    fn connect(&self) -> Result<Box<dyn IoStream>, RpcError> {
        #[cfg(unix)]
        {
            let stream = UnixStream::connect(&self.socket_path).map_err(|error| {
                bridge_error(
                    "BRIDGE_UNAVAILABLE",
                    format!(
                        "connect plugin-bridge socket {}: {error}",
                        self.socket_path.display()
                    ),
                )
            })?;
            Ok(Box::new(stream))
        }
        #[cfg(not(unix))]
        {
            let _ = &self.socket_path;
            Err(bridge_error(
                "BRIDGE_UNAVAILABLE",
                "plugin-bridge worker-group transport is only supported on Unix-like systems"
                    .to_string(),
            ))
        }
    }

    pub fn request(&self, request: HostRequest) -> Result<Vec<u8>, RpcError> {
        let mut stream = self.connect()?;
        write_frame(
            &mut stream,
            &ClientMessage::HostHello {
                protocol: BRIDGE_PROTOCOL_VERSION,
                token: self.token.clone(),
            },
        )
        .map_err(io_error)?;
        match read_frame::<ServerMessage>(&mut stream).map_err(io_error)? {
            Some(ServerMessage::HelloAck { protocol }) if protocol == BRIDGE_PROTOCOL_VERSION => {}
            Some(ServerMessage::HelloAck { protocol }) => {
                return Err(bridge_error(
                    "BRIDGE_VERSION_MISMATCH",
                    format!(
                        "bridge protocol {protocol} does not match client {BRIDGE_PROTOCOL_VERSION}"
                    ),
                ))
            }
            other => {
                return Err(bridge_error(
                    "BRIDGE_PROTOCOL",
                    format!("unexpected bridge handshake reply: {other:?}"),
                ))
            }
        }
        write_frame(&mut stream, &ClientMessage::HostRequest { id: 1, request })
            .map_err(io_error)?;
        match read_frame::<ServerMessage>(&mut stream).map_err(io_error)? {
            Some(ServerMessage::HostResponse { id: 1, result }) => result,
            Some(other) => Err(bridge_error(
                "BRIDGE_PROTOCOL",
                format!("unexpected bridge message: {other:?}"),
            )),
            None => Err(bridge_error(
                "BRIDGE_IO",
                "plugin-bridge closed connection before replying",
            )),
        }
    }

    pub fn ping(&self) -> Result<u32, RpcError> {
        decode(&self.request(HostRequest::Ping)?, "ping")
    }

    pub fn get_policy(&self) -> Result<ExecutionPolicy, RpcError> {
        decode(&self.request(HostRequest::GetPolicy)?, "get_policy")
    }

    pub fn set_policy(&self, policy: ExecutionPolicy) -> Result<ExecutionPolicy, RpcError> {
        decode(
            &self.request(HostRequest::SetPolicy { policy })?,
            "set_policy",
        )
    }

    pub fn ensure_remote(
        &self,
        group: &str,
        spec: RemotePluginSpec,
    ) -> Result<RemoteReady, RpcError> {
        decode(
            &self.request(HostRequest::EnsureRemote {
                group: group.to_string(),
                spec,
            })?,
            "ensure_remote",
        )
    }

    pub fn remove_remote(&self, plugin_id: &str, generation_id: u64) -> Result<(), RpcError> {
        self.request(HostRequest::RemoveRemote {
            plugin_id: plugin_id.to_string(),
            generation_id,
        })?;
        Ok(())
    }

    pub fn unload_all(&self) -> Result<(), RpcError> {
        self.request(HostRequest::UnloadAll)?;
        Ok(())
    }

    pub fn invoke(
        &self,
        plugin_id: &str,
        generation_id: u64,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<RpcResponse, RpcError> {
        let bytes = self.request(HostRequest::Invoke {
            plugin_id: plugin_id.to_string(),
            generation_id,
            caller_id: caller_id.to_string(),
            request,
        })?;
        clevis_rpc::decode_response(&bytes)
            .map_err(|error| bridge_error("BRIDGE_DECODE", error.to_string()))
    }

    pub fn stream(
        &self,
        plugin_id: &str,
        generation_id: u64,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<Vec<Vec<u8>>, RpcError> {
        decode(
            &self.request(HostRequest::Stream {
                plugin_id: plugin_id.to_string(),
                generation_id,
                caller_id: caller_id.to_string(),
                request,
            })?,
            "stream",
        )
    }

    pub fn health(&self, plugin_id: &str, generation_id: u64) -> Result<(), RpcError> {
        self.request(HostRequest::Health {
            plugin_id: plugin_id.to_string(),
            generation_id,
        })?;
        Ok(())
    }

    pub fn migrate_state(
        &self,
        plugin_id: &str,
        generation_id: u64,
        from_schema: u32,
        to_schema: u32,
        snapshot: &[u8],
    ) -> Result<Vec<u8>, RpcError> {
        self.request(HostRequest::MigrateState {
            plugin_id: plugin_id.to_string(),
            generation_id,
            from_schema,
            to_schema,
            snapshot: snapshot.to_vec(),
        })
    }

    pub fn close(
        &self,
        plugin_id: &str,
        generation_id: u64,
        reason: &str,
        payload: Vec<u8>,
    ) -> Result<(), RpcError> {
        self.request(HostRequest::Close {
            plugin_id: plugin_id.to_string(),
            generation_id,
            reason: reason.to_string(),
            payload,
        })?;
        Ok(())
    }

    pub fn status(&self) -> Result<BridgeStatus, RpcError> {
        decode(&self.request(HostRequest::Status)?, "status")
    }

    pub fn restart_group(&self, group_id: &str) -> Result<GroupInfo, RpcError> {
        decode(
            &self.request(HostRequest::RestartGroup {
                group_id: group_id.to_string(),
            })?,
            "restart_group",
        )
    }

    pub fn stop_group(&self, group_id: &str) -> Result<GroupInfo, RpcError> {
        decode(
            &self.request(HostRequest::StopGroup {
                group_id: group_id.to_string(),
            })?,
            "stop_group",
        )
    }

    pub fn shutdown(&self) -> Result<(), RpcError> {
        self.request(HostRequest::Shutdown)?;
        Ok(())
    }

    /// Returns the configured execution target for a plugin's service paths.
    /// Any lookup or policy error is returned to the caller and must not be
    /// treated as a local fallback when a bridge client is installed.
    pub fn resolve_target(&self, paths: &[String]) -> Result<ExecutionTarget, RpcError> {
        let policy = self.get_policy()?;
        policy
            .target_for_paths(paths)
            .map_err(|message| bridge_error("POLICY_CONFLICT", message))
    }
}

/// Maps a worker/bridge error code to the ABI status code expected by both
/// the plugin SDK and the host API.
pub fn status_for_rpc_error(error: &RpcError) -> i32 {
    match error.code.as_str() {
        "PERMISSION_DENIED" => STATUS_PERMISSION_DENIED,
        "NOT_FOUND" => STATUS_NOT_FOUND,
        "TIMEOUT" => STATUS_TIMEOUT,
        "CANCELLED" => STATUS_CANCELLED,
        "NOT_SUPPORTED" | "BRIDGE_UNAVAILABLE" | "WORKER_UNAVAILABLE" => STATUS_UNAVAILABLE,
        _ => STATUS_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(unix)]
    use std::sync::Arc;
    #[cfg(unix)]
    use std::thread;

    #[test]
    fn framing_roundtrips_and_detects_clean_eof() {
        let message = ClientMessage::WorkerHello {
            protocol: BRIDGE_PROTOCOL_VERSION,
            group_id: "g1".into(),
            worker_id: "w1".into(),
            pid: 42,
            token: "secret".into(),
        };
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &message).unwrap();
        let mut cursor = Cursor::new(bytes.clone());
        let decoded: Option<ClientMessage> = read_frame(&mut cursor).unwrap();
        match decoded.unwrap() {
            ClientMessage::WorkerHello {
                protocol,
                group_id,
                worker_id,
                pid,
                token,
            } => {
                assert_eq!(protocol, BRIDGE_PROTOCOL_VERSION);
                assert_eq!(group_id, "g1");
                assert_eq!(worker_id, "w1");
                assert_eq!(pid, 42);
                assert_eq!(token, "secret");
            }
            other => panic!("unexpected message: {other:?}"),
        }
        let mut eof = Cursor::new(bytes);
        let _: Option<ClientMessage> = read_frame(&mut eof).unwrap();
        let none: Option<ClientMessage> = read_frame(&mut eof).unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn execution_policy_uses_longest_segment_prefix() {
        let mut policy = ExecutionPolicy::default();
        policy = policy
            .with_rule("/demo/a", ExecutionTarget::Group("g1".into()))
            .unwrap();
        policy = policy
            .with_rule("/demo/a/extra", ExecutionTarget::Group("g2".into()))
            .unwrap();
        policy = policy.with_rule("/team/x", ExecutionTarget::Local).unwrap();
        assert_eq!(
            policy.target_for_path("/demo/a"),
            ExecutionTarget::Group("g1".into())
        );
        assert_eq!(
            policy.target_for_path("/demo/a/extra"),
            ExecutionTarget::Group("g2".into())
        );
        assert_eq!(
            policy.target_for_path("/demo/a/other"),
            ExecutionTarget::Group("g1".into())
        );
        assert_eq!(policy.target_for_path("/demo/ab"), ExecutionTarget::Local);
        assert_eq!(policy.target_for_path("/team/x/y"), ExecutionTarget::Local);
        assert_eq!(
            policy
                .target_for_paths(&["/demo/a".into(), "/demo/a/extra".into()])
                .unwrap(),
            ExecutionTarget::Group("g2".into())
        );
        let conflict = ExecutionPolicy::default()
            .with_rule("/demo/a", ExecutionTarget::Group("g1".into()))
            .unwrap()
            .with_rule("/demo/a", ExecutionTarget::Group("g2".into()))
            .unwrap();
        assert_eq!(
            conflict.target_for_path("/demo/a"),
            ExecutionTarget::Group("g2".into())
        );
    }

    #[test]
    fn execution_target_parses_only_local_or_group_prefix() {
        assert_eq!(
            ExecutionTarget::parse("local").unwrap(),
            ExecutionTarget::Local
        );
        assert_eq!(
            ExecutionTarget::parse("group:alpha-1").unwrap(),
            ExecutionTarget::Group("alpha-1".into())
        );
        assert!(ExecutionTarget::parse("remote").is_err());
        assert!(ExecutionTarget::parse("group:").is_err());
        assert!(ExecutionTarget::parse("group:../bad").is_err());
        assert_eq!(
            ExecutionTarget::Group("g1".into()).policy_string(),
            "group:g1"
        );
    }

    #[cfg(unix)]
    #[test]
    fn bridge_client_roundtrips_policy_and_concurrent_calls() {
        let socket = std::env::temp_dir().join(format!(
            "clevis-bridge-protocol-test-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let counter = Arc::new(AtomicU64::new(0));
        let server_counter = counter.clone();
        let server = thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let hello: ClientMessage = read_frame(&mut stream).unwrap().unwrap();
                assert!(matches!(
                    hello,
                    ClientMessage::HostHello { token, .. } if token == "test-token"
                ));
                write_frame(
                    &mut stream,
                    &ServerMessage::HelloAck {
                        protocol: BRIDGE_PROTOCOL_VERSION,
                    },
                )
                .unwrap();
                let request: ClientMessage = read_frame(&mut stream).unwrap().unwrap();
                if let ClientMessage::HostRequest { id, request } = request {
                    let result = match request {
                        HostRequest::Ping => {
                            Ok(bincode::serialize(&BRIDGE_PROTOCOL_VERSION).unwrap())
                        }
                        HostRequest::GetPolicy => {
                            let mut policy = ExecutionPolicy {
                                epoch: server_counter.fetch_add(1, Ordering::Relaxed) + 1,
                                ..Default::default()
                            };
                            policy
                                .path_rules
                                .insert("/demo/a".into(), ExecutionTarget::Group("g1".into()));
                            Ok(bincode::serialize(&policy).unwrap())
                        }
                        HostRequest::Status => {
                            let status = BridgeStatus {
                                protocol: BRIDGE_PROTOCOL_VERSION,
                                epoch: server_counter.load(Ordering::Relaxed),
                                ..Default::default()
                            };
                            Ok(bincode::serialize(&status).unwrap())
                        }
                        other => Err(RpcError::new(
                            "UNSUPPORTED",
                            format!("unexpected request {other:?}"),
                        )),
                    };
                    write_frame(&mut stream, &ServerMessage::HostResponse { id, result }).unwrap();
                }
            }
        });
        let client = BridgeClient::new(&socket).with_token("test-token");
        assert_eq!(client.ping().unwrap(), BRIDGE_PROTOCOL_VERSION);
        let policy = client.get_policy().unwrap();
        assert_eq!(policy.epoch, 1);
        assert_eq!(
            policy.target_for_path("/demo/a/x"),
            ExecutionTarget::Group("g1".into())
        );
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let client = client.clone();
                thread::spawn(move || client.get_policy().unwrap())
            })
            .collect();
        for handle in handles {
            assert!(handle.join().unwrap().epoch >= 2);
        }
        server.join().unwrap();
        let _ = std::fs::remove_file(&socket);
    }
}
